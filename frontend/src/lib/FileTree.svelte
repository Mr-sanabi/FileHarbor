<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { dateLabel, numberLabel, percentLabel, sizeLabel, visibleRows } from './file-tree';
  import type { SortColumn, TreeNode, TreeRow } from './file-tree';

  let { root, onselection }: { root: TreeNode; onselection: (name: string) => void } = $props();

  const columns: { id: SortColumn; label: string; width: number; minimum: number }[] = [
    { id: 'name', label: 'Name', width: 410, minimum: 160 },
    { id: 'size', label: 'Size', width: 108, minimum: 78 },
    { id: 'allocated', label: 'Allocated', width: 108, minimum: 78 },
    { id: 'files', label: 'Files', width: 78, minimum: 60 },
    { id: 'folders', label: 'Folders', width: 82, minimum: 62 },
    { id: 'percentage', label: '% of Parent', width: 140, minimum: 105 },
    { id: 'modified', label: 'Modified', width: 124, minimum: 100 },
  ];

  let widths = $state(columns.map((column) => column.width));
  let viewportWidth = $state(0);
  let fillColumn = $state(columns.length - 1);
  // App remounts this tree when the selected root changes.
  let expanded = $state.raw<Set<string>>(new Set([untrack(() => root.id)]));
  let selected = $state<string | null>(null);
  let sortColumn = $state<SortColumn>('size');
  let descending = $state(true);
  let resize: { index: number; clientX: number; width: number } | null = null;
  const rows = $derived(visibleRows(root, expanded, sortColumn, descending));
  const focusedId = $derived(rows.some((row) => row.node.id === selected) ? selected : root.id);
  const widthSum = $derived(widths.reduce((sum, width) => sum + width, 0));
  const tableWidth = $derived(Math.max(widthSum, viewportWidth));
  const renderedWidths = $derived(
    widths.map((width, index) => width + (index === fillColumn ? tableWidth - widthSum : 0)),
  );

  function sort(column: SortColumn) {
    if (column === sortColumn) {
      descending = !descending;
    } else {
      sortColumn = column;
      descending = column !== 'name';
    }
  }

  async function select(id: string) {
    selected = id;
    onselection(rows.find((row) => row.node.id === id)?.node.name ?? '');
    await tick();
    document.getElementById(`tree-row-${id}`)?.focus();
  }

  function toggle(row: TreeRow) {
    if (!row.node.children.length) return;
    const next = new Set(expanded);
    if (next.has(row.node.id)) {
      next.delete(row.node.id);
      if (selected && isDescendant(selected, row.node.id)) void select(row.node.id);
    } else {
      next.add(row.node.id);
    }
    expanded = next;
  }

  function isDescendant(id: string, ancestorId: string) {
    let parentId = rows.find((row) => row.node.id === id)?.parentId;
    while (parentId) {
      if (parentId === ancestorId) return true;
      parentId = rows.find((row) => row.node.id === parentId)?.parentId;
    }
    return false;
  }

  function rowKey(event: KeyboardEvent, row: TreeRow, index: number) {
    if (event.target !== event.currentTarget) return;
    let target: string | undefined;
    switch (event.key) {
      case 'ArrowDown':
        target = rows[index + 1]?.node.id;
        break;
      case 'ArrowUp':
        target = rows[index - 1]?.node.id;
        break;
      case 'Home':
        target = rows[0]?.node.id;
        break;
      case 'End':
        target = rows.at(-1)?.node.id;
        break;
      case 'ArrowLeft':
        if (row.node.children.length && expanded.has(row.node.id)) toggle(row);
        else target = row.parentId ?? undefined;
        break;
      case 'ArrowRight':
        if (row.node.children.length && !expanded.has(row.node.id)) toggle(row);
        else if (rows[index + 1]?.parentId === row.node.id) target = rows[index + 1].node.id;
        break;
      case 'Enter':
      case ' ':
        toggle(row);
        break;
      default:
        return;
    }
    event.preventDefault();
    if (target) void select(target);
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

<div class="tree-scroll" bind:clientWidth={viewportWidth}>
  <!-- svelte-ignore a11y_no_noninteractive_element_to_interactive_role (ARIA treegrid supports native table markup) -->
  <table
    class="file-tree"
    role="treegrid"
    aria-label="Directory contents"
    style:width={`${tableWidth}px`}
  >
    <colgroup>
      {#each columns as column, index (column.id)}
        <col style:width={`${renderedWidths[index]}px`} />
      {/each}
    </colgroup>
    <thead>
      <tr>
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
      {#each rows as row, index (row.node.id)}
        {@const hasChildren = row.node.children.length > 0}
        {@const isExpanded = expanded.has(row.node.id)}
        <tr
          id={`tree-row-${row.node.id}`}
          aria-level={row.depth + 1}
          aria-expanded={hasChildren ? isExpanded : undefined}
          aria-selected={selected === row.node.id}
          tabindex={focusedId === row.node.id ? 0 : -1}
          onclick={() => select(row.node.id)}
          onkeydown={(event) => rowKey(event, row, index)}
        >
          <td class="tree-name">
            {#if root.size}
              <span
                class="name-size-bar"
                aria-hidden="true"
                style:width={`${(row.node.size / root.size) * 100}%`}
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
                    void select(row.node.id);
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
              <span class="entry-name" title={row.node.name}>{row.node.name}</span>
            </div>
          </td>
          <td class="number">{sizeLabel(row.node.size)}</td>
          <td class="number">{sizeLabel(row.node.allocated)}</td>
          <td class="number">{numberLabel(row.node.files)}</td>
          <td class="number">{numberLabel(row.node.folders)}</td>
          <td class="share">
            <div class="share-content">
              {#if row.fraction !== null}
                <span class="share-track" aria-hidden="true">
                  <span style:width={`${row.fraction * 100}%`}></span>
                </span>
              {/if}
              <span class="share-number">{percentLabel(row.fraction)}</span>
            </div>
          </td>
          <td>{dateLabel(row.node.modified)}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>
