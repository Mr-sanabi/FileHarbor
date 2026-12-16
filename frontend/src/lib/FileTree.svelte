<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { dateLabel, numberLabel, percentLabel, sizeLabel } from './file-tree';
  import type { ReadChildren, SortColumn, TreeChanges, TreeEntry, TreeRow } from './file-tree';
  import { projectTree, rowAt } from './tree-viewport';
  import type { ChildCache } from './tree-viewport';

  let {
    root,
    readChildren,
    updates,
    onselection,
    oncontext,
    onerror,
  }: {
    root: TreeEntry | null;
    readChildren: ReadChildren;
    updates: TreeChanges | null;
    onselection: (entry: TreeEntry) => void;
    oncontext?: (event: MouseEvent | KeyboardEvent, entry: TreeEntry) => void;
    onerror: (message: string) => void;
  } = $props();

  const columns: { id: SortColumn; label: string; width: number; minimum: number }[] = [
    { id: 'name', label: 'Name', width: 410, minimum: 160 },
    { id: 'size', label: 'Size', width: 108, minimum: 78 },
    { id: 'allocated', label: 'Allocated', width: 108, minimum: 78 },
    { id: 'files', label: 'Files', width: 78, minimum: 60 },
    { id: 'folders', label: 'Folders', width: 82, minimum: 62 },
    { id: 'percentage', label: '% of Parent', width: 140, minimum: 105 },
    { id: 'modified', label: 'Modified', width: 124, minimum: 100 },
  ];
  const PAGE_SIZE = 128;
  const KEEP_PAGES = 8;
  const MAX_PAGE_REQUESTS = 4;
  const ROW_HEIGHT = 24;
  const HEADER_HEIGHT = 27;
  const OVERSCAN = 8;
  // Keep the scroll plane below the browser's maximum layout height.
  const MAX_BODY_HEIGHT = 20_000_000;

  let widths = $state(columns.map((column) => column.width));
  let viewportWidth = $state(0);
  let viewportHeight = $state(0);
  let scrollTop = $state(0);
  let scrollPane: HTMLDivElement;
  let fillColumn = $state(columns.length - 1);
  let expanded = $state.raw<Set<string>>(new Set());
  let cache = $state.raw<Map<string, ChildCache>>(new Map());
  let neededRevisions = $state.raw<Map<string, number>>(new Map());
  let resetRevision = $state(0);
  let failed = $state.raw<Set<string>>(new Set());
  const pending = new Map<string, Promise<void>>();
  let pageRequests = $state(0);
  let selected = $state<string | null>(null);
  let sortColumn = $state<SortColumn>('size');
  let descending = $state(true);
  let resize: { index: number; clientX: number; width: number } | null = null;
  let sortGeneration = 0;
  let focusRequest = 0;
  let destroyed = false;

  const projection = $derived(
    root ? projectTree(root, expanded, cache) : { length: 0, segments: [], rowsById: new Map() },
  );
  const bodyViewport = $derived(Math.max(ROW_HEIGHT, viewportHeight - HEADER_HEIGHT));
  const logicalHeight = $derived(projection.length * ROW_HEIGHT);
  const bodyHeight = $derived(Math.min(MAX_BODY_HEIGHT, logicalHeight));
  const scrollScale = $derived(
    bodyHeight < logicalHeight ? (logicalHeight - bodyViewport) / (bodyHeight - bodyViewport) : 1,
  );
  const logicalScroll = $derived(scrollTop * scrollScale);
  const first = $derived(
    Math.min(projection.length, Math.max(0, Math.floor(logicalScroll / ROW_HEIGHT) - OVERSCAN)),
  );
  const last = $derived(
    Math.min(projection.length, Math.ceil((logicalScroll + bodyViewport) / ROW_HEIGHT) + OVERSCAN),
  );
  const visible = $derived(
    Array.from({ length: Math.max(0, last - first) }, (_, index) =>
      rowAt(projection.segments, first + index)!,
    ),
  );
  const spacerSpace = $derived(Math.max(0, bodyHeight - visible.length * ROW_HEIGHT));
  const topSpacer = $derived(
    Math.min(spacerSpace, Math.max(0, scrollTop + first * ROW_HEIGHT - logicalScroll)),
  );
  const bottomSpacer = $derived(spacerSpace - topSpacer);
  const focusedId = $derived(
    visible.some((row) => 'node' in row && row.node.id === selected)
      ? selected
      : visible.find((row) => 'node' in row)?.node.id,
  );
  const widthSum = $derived(widths.reduce((sum, width) => sum + width, 0));
  const tableWidth = $derived(Math.max(widthSum, viewportWidth));
  const renderedWidths = $derived(
    widths.map((width, index) => width + (index === fillColumn ? tableWidth - widthSum : 0)),
  );

  $effect(() => {
    const id = root?.id;
    if (id) untrack(() => (expanded = new Set([id])));
  });

  $effect(() => {
    const change = updates;
    if (!change) return;
    untrack(() => {
      if (change.reset) resetRevision = change.revision;
      const revisions = new Map(neededRevisions);
      for (const id of change.parents) {
        if (cache.has(id) || expanded.has(id)) revisions.set(id, change.revision);
      }
      neededRevisions = revisions;
      // A new publication can resolve a transient page failure.
      if (failed.size) failed = new Set();
    });
  });

  function pageOffset(offset: number) {
    return Math.floor(offset / PAGE_SIZE) * PAGE_SIZE;
  }

  function pageKey(id: string, offset: number) {
    return `${id}:${pageOffset(offset)}`;
  }

  function requiredRevision(id: string) {
    return Math.max(resetRevision, neededRevisions.get(id) ?? 0);
  }

  function pageNeeded(id: string, offset: number) {
    const page = cache.get(id)?.pages.get(pageOffset(offset));
    return !page || page.revision < requiredRevision(id);
  }

  $effect(() => {
    const needed = new Map<string, { id: string; offset: number }>();
    if (pageRequests >= MAX_PAGE_REQUESTS) return;
    for (const row of visible) {
      if (row.parentId === null) continue;
      const key = pageKey(row.parentId, row.offset);
      if (!failed.has(key) && pageNeeded(row.parentId, row.offset)) {
        needed.set(key, { id: row.parentId, offset: row.offset });
      }
    }
    untrack(() => {
      for (const { id, offset } of needed.values()) {
        if (pageRequests >= MAX_PAGE_REQUESTS) break;
        void requestPage(id, offset);
      }
    });
  });

  $effect(() => () => {
    destroyed = true;
  });

  function requestPage(id: string, offset: number) {
    const epoch = sortGeneration;
    const start = pageOffset(offset);
    const key = pageKey(id, start);
    const requestKey = `${epoch}:${key}`;
    const existing = pending.get(requestKey);
    if (existing) return existing;
    pageRequests += 1;
    const job = readChildren(id, start, PAGE_SIZE, sortColumn, descending)
      .then((page) => {
        if (
          destroyed ||
          epoch !== sortGeneration ||
          !expanded.has(id) ||
          !projection.rowsById.has(id)
        ) {
          return;
        }
        const previous = cache.get(id);
        const pages = new Map(previous?.pages);
        pages.delete(start);
        pages.set(start, page);
        for (const [otherStart, otherPage] of pages) {
          if (pages.size <= KEEP_PAGES) break;
          if (
            otherStart !== start &&
            !otherPage.items.some((node) => expanded.has(node.id) || node.id === selected)
          ) {
            pages.delete(otherStart);
          }
        }
        const newer = !previous || page.revision >= previous.revision;
        cache = new Map(cache).set(id, {
          total: newer ? page.total : previous.total,
          revision: newer ? page.revision : previous.revision,
          pages,
        });
        if (failed.has(key)) {
          const recovery = new Set(failed);
          recovery.delete(key);
          failed = recovery;
        }
        if (!failed.size) onerror('');
      })
      .catch((error: unknown) => {
        if (destroyed || epoch !== sortGeneration || !expanded.has(id)) return;
        failed = new Set(failed).add(key);
        onerror(error instanceof Error ? error.message : 'Unable to load directory contents.');
      })
      .finally(() => {
        pending.delete(requestKey);
        if (!destroyed) pageRequests -= 1;
      });
    pending.set(requestKey, job);
    return job;
  }

  function sort(column: SortColumn) {
    sortGeneration += 1;
    focusRequest += 1;
    if (column === sortColumn) {
      descending = !descending;
    } else {
      sortColumn = column;
      descending = column !== 'name';
    }
    failed = new Set();
    onerror('');
    cache = new Map();
    if (scrollPane) scrollPane.scrollTop = 0;
  }

  async function select(row: TreeRow) {
    focusRequest += 1;
    selected = row.node.id;
    onselection(row.node);
    await tick();
    document.getElementById(`tree-row-${row.node.id}`)?.focus({ preventScroll: true });
  }

  function toggle(row: TreeRow) {
    if (!row.node.childCount) return;
    const next = new Set(expanded);
    if (next.has(row.node.id)) {
      next.delete(row.node.id);
      if (selected && isDescendant(selected, row.node.id)) void select(row);
      const retained = new Map(cache);
      const revisions = new Map(neededRevisions);
      for (const id of cache.keys()) {
        if (id === row.node.id || isDescendant(id, row.node.id)) {
          retained.delete(id);
          revisions.delete(id);
        }
      }
      cache = retained;
      neededRevisions = revisions;
    } else {
      next.add(row.node.id);
    }
    expanded = next;
    failed = new Set();
    onerror('');
  }

  function isDescendant(id: string, ancestorId: string) {
    let parentId = projection.rowsById.get(id)?.parentId;
    while (parentId) {
      if (parentId === ancestorId) return true;
      parentId = projection.rowsById.get(parentId)?.parentId;
    }
    return false;
  }

  async function focusAt(index: number) {
    let row = rowAt(projection.segments, index);
    if (!row || !scrollPane) return;
    const request = ++focusRequest;
    const top = index * ROW_HEIGHT;
    if (top < logicalScroll) scrollPane.scrollTop = top / scrollScale;
    else if (top + ROW_HEIGHT > logicalScroll + bodyViewport)
      scrollPane.scrollTop = (top + ROW_HEIGHT - bodyViewport) / scrollScale;
    scrollTop = scrollPane.scrollTop;
    if (!('node' in row)) {
      await requestPage(row.parentId, row.offset);
      if (request !== focusRequest || destroyed) return;
      row = rowAt(projection.segments, index);
    }
    if (row && 'node' in row) await select(row);
  }

  function rowKey(event: KeyboardEvent, row: TreeRow, index: number) {
    if (event.target !== event.currentTarget) return;
    let target: number | undefined;
    switch (event.key) {
      case 'ArrowDown':
        target = index + 1;
        break;
      case 'ArrowUp':
        target = index - 1;
        break;
      case 'PageDown':
        target = Math.min(projection.length - 1, index + Math.floor(viewportHeight / ROW_HEIGHT));
        break;
      case 'PageUp':
        target = Math.max(0, index - Math.floor(viewportHeight / ROW_HEIGHT));
        break;
      case 'Home':
        target = 0;
        break;
      case 'End':
        target = projection.length - 1;
        break;
      case 'ArrowLeft':
        if (row.node.childCount && expanded.has(row.node.id)) toggle(row);
        else if (row.parentId) target = projection.rowsById.get(row.parentId)?.index;
        break;
      case 'ArrowRight':
        if (row.node.childCount && !expanded.has(row.node.id)) toggle(row);
        else if (expanded.has(row.node.id) && row.node.childCount) target = index + 1;
        break;
      case 'Enter':
      case ' ':
        toggle(row);
        break;
      default:
        return;
    }
    event.preventDefault();
    if (target !== undefined) void focusAt(target);
  }

  function byteLabel(bytes: number | null, partial?: boolean) {
    return `${partial && bytes !== null ? '≥ ' : ''}${sizeLabel(bytes)}`;
  }

  function entryTitle(node: TreeEntry) {
    if (node.link) return `${node.name} (link not followed)`;
    if (node.hardlinkAlias) return `${node.name} (allocated bytes counted at another hard link)`;
    if (node.partial) return `${node.name} (partial result)`;
    return node.name;
  }

  function startResize(event: PointerEvent & { currentTarget: HTMLButtonElement }, index: number) {
    if (event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    resize = { index, clientX: event.clientX, width: prepareResize(index) };
  }

  function prepareResize(index: number) {
    widths = [...renderedWidths];
    // Let another column absorb spare width, keeping the dragged boundary exact.
    fillColumn = index === columns.length - 1 ? 0 : columns.length - 1;
    return widths[index];
  }

  function setWidth(index: number, width: number) {
    widths[index] = Math.max(columns[index].minimum, Math.min(1400, width));
  }

  function moveResize(event: PointerEvent) {
    if (resize) setWidth(resize.index, resize.width + event.clientX - resize.clientX);
  }

  function keyboardResize(event: KeyboardEvent, index: number) {
    const offset = event.key === 'ArrowLeft' ? -12 : event.key === 'ArrowRight' ? 12 : 0;
    if (!offset) return;
    event.preventDefault();
    setWidth(index, prepareResize(index) + offset);
  }
</script>

<div
  class="tree-scroll"
  bind:this={scrollPane}
  bind:clientWidth={viewportWidth}
  bind:clientHeight={viewportHeight}
  onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}
>
  <!-- svelte-ignore a11y_no_noninteractive_element_to_interactive_role (ARIA treegrid supports native table markup) -->
  <table
    class="file-tree"
    role="treegrid"
    aria-label="Directory contents"
    aria-rowcount={projection.length + 1}
    style:width={`${tableWidth}px`}
  >
    <colgroup>
      {#each columns as column, index (column.id)}
        <col style:width={`${renderedWidths[index]}px`} />
      {/each}
    </colgroup>
    <thead>
      <tr aria-rowindex={1}>
        {#each columns as column, index (column.id)}
          <th
            scope="col"
            aria-sort={sortColumn === column.id
              ? descending
                ? 'descending'
                : 'ascending'
              : undefined}
          >
            <button type="button" class="sort-button" onclick={() => sort(column.id)}>
              {column.label}
              {#if sortColumn === column.id}
                <span class="sort-indicator" aria-hidden="true">{descending ? '▾' : '▴'}</span>
              {/if}
            </button>
            <button
              type="button"
              class="column-resizer"
              aria-label={`Resize ${column.label} column`}
              onpointerdown={(event) => startResize(event, index)}
              onpointermove={moveResize}
              onlostpointercapture={() => (resize = null)}
              onkeydown={(event) => keyboardResize(event, index)}
            ></button>
          </th>
        {/each}
      </tr>
    </thead>
    <tbody>
      {#if topSpacer}
        <tr class="tree-spacer" aria-hidden="true">
          <td colspan={columns.length} style:height={`${topSpacer}px`}></td>
        </tr>
      {/if}
      {#each visible as row ('node' in row ? row.node.id : `gap:${row.index}`)}
        {#if 'node' in row}
          {@const hasChildren = row.node.childCount > 0}
          {@const isExpanded = expanded.has(row.node.id)}
          <tr
            id={`tree-row-${row.node.id}`}
            aria-rowindex={row.index + 2}
            aria-level={row.depth + 1}
            aria-expanded={hasChildren ? isExpanded : undefined}
            aria-selected={selected === row.node.id}
            tabindex={focusedId === row.node.id ? 0 : -1}
            onclick={() => select(row)}
            oncontextmenu={(event) => oncontext?.(event, row.node)}
            onkeydown={(event) => {
              if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
                oncontext?.(event, row.node);
              } else rowKey(event, row, row.index);
            }}
          >
            <td class="tree-name">
              {#if root?.size && row.node.size !== null}
                <span
                  class="name-size-bar"
                  aria-hidden="true"
                  style:width={`${Math.min(100, (row.node.size / root.size) * 100)}%`}
                ></span>
              {/if}
              <div class="node-name" style:--depth={row.depth}>
                {#if hasChildren}
                  <button
                    type="button"
                    class="expander"
                    tabindex="-1"
                    aria-label={`${isExpanded ? 'Collapse' : 'Expand'} ${row.node.name}`}
                    onclick={(event) => {
                      event.stopPropagation();
                      void select(row);
                      toggle(row);
                    }}
                  >
                    <span class:expanded={isExpanded} aria-hidden="true"></span>
                  </button>
                {:else}
                  <span class="expander-spacer"></span>
                {/if}
                {#if row.node.kind === 'directory'}
                  <svg class="entry-icon" viewBox="0 0 16 16" aria-hidden="true" fill="none">
                    <path d="M1.5 4h5l1.5 2h6.5v7h-13z" />
                  </svg>
                {:else}
                  <svg class="entry-icon" viewBox="0 0 16 16" aria-hidden="true" fill="none">
                    <path d="M4 1.5h5l3 3v10H4zm5 0v3h3" />
                  </svg>
                {/if}
                <span class="entry-name" title={entryTitle(row.node)}>{row.node.name}</span>
              </div>
            </td>
            <td class="number">{byteLabel(row.node.size, row.node.partial)}</td>
            <td
              class="number"
              title={row.node.hardlinkAlias
                ? 'Allocated bytes counted at another hard link'
                : undefined}
            >
              {byteLabel(row.node.allocated, row.node.allocatedPartial)}
            </td>
            <td class="number">{numberLabel(row.node.files)}</td>
            <td class="number">{numberLabel(row.node.folders)}</td>
            <td class="share">
              <div class="share-content">
                {#if row.fraction !== null}
                  <span class="share-track" aria-hidden="true">
                    <span style:width={`${Math.min(100, row.fraction * 100)}%`}></span>
                  </span>
                {/if}
                <span class="share-number">{percentLabel(row.fraction)}</span>
              </div>
            </td>
            <td>{dateLabel(row.node.modified)}</td>
          </tr>
        {:else}
          <tr class="tree-placeholder" aria-hidden="true">
            <td colspan={columns.length}>
              {#if row.index === first || row.offset % PAGE_SIZE === 0}
                <span class="node-name" style:--depth={row.depth}>
                  {failed.has(pageKey(row.parentId, row.offset))
                    ? 'Directory page unavailable'
                    : 'Loading…'}
                </span>
              {/if}
            </td>
          </tr>
        {/if}
      {/each}
      {#if bottomSpacer}
        <tr class="tree-spacer" aria-hidden="true">
          <td colspan={columns.length} style:height={`${bottomSpacer}px`}></td>
        </tr>
      {/if}
    </tbody>
  </table>
</div>
