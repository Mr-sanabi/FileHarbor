<script lang="ts">
  import { onDestroy } from 'svelte';
  import { desktopTree } from './desktop-tree';
  import type { FileMatch, FilterKind } from './desktop-tree';
  import { numberLabel } from './file-tree';
  import type { TreeEntry } from './file-tree';

  const pageSize = 128;
  let {
    generation,
    folder,
    oncontext,
  }: {
    generation: number;
    folder: TreeEntry;
    oncontext: (event: MouseEvent | KeyboardEvent, file: FileMatch) => void;
  } = $props();

  let kind = $state<FilterKind>('extension');
  let extension = $state('');
  let rows = $state.raw<FileMatch[]>([]);
  let offset = $state(0);
  let busy = $state(false);
  let done = $state(false);
  let searched = $state(false);
  let error = $state('');
  let sequence = 0;
  let filterId = 0;
  let scroll: HTMLDivElement;

  onDestroy(() => {
    sequence += 1;
  });

  function reset() {
    sequence += 1;
    rows = [];
    offset = 0;
    searched = false;
    busy = false;
    done = false;
    error = '';
  }

  async function load(first: boolean) {
    if (busy) return;
    const request = ++sequence;
    const previous = first ? [] : rows;
    const previousOffset = first ? 0 : offset;
    let items: FileMatch[] = [];
    busy = true;
    error = '';
    done = false;
    searched = true;
    if (first) {
      rows = [];
      offset = 0;
    }
    try {
      if (first) {
        const id = await desktopTree.startFilter(generation, folder.id, kind, extension);
        if (sequence !== request) return;
        filterId = id;
      }
      while (items.length < pageSize && !done) {
        const batch = await desktopTree.readFilter(generation, filterId, pageSize - items.length);
        if (sequence !== request) return;
        done = batch.done;
        if (batch.items.length) {
          if (!items.length) scroll.scrollTop = 0;
          items = [...items, ...batch.items];
          offset = previousOffset + previous.length;
          rows = items;
        }
      }
    } catch (failure) {
      if (sequence === request) {
        error = failure instanceof Error ? failure.message : 'File search failed.';
        done = true;
      }
    } finally {
      if (sequence === request) busy = false;
    }
  }
</script>

<section class="filter-panel" aria-label="Find files">
  <form
    class="filter-controls"
    onsubmit={(event) => {
      event.preventDefault();
      void load(true);
    }}
  >
    <strong title={folder.name}>{folder.name}</strong>
    <div class="filter-fields">
      <select
        class="toolbar-control"
        aria-label="File type filter"
        bind:value={kind}
        onchange={reset}
      >
        <option value="extension">Extension</option>
        <option value="images">Images</option>
      </select>
      {#if kind === 'extension'}
        <input
          class="toolbar-control"
          type="text"
          placeholder=".pdf"
          aria-label="File extension"
          maxlength="255"
          required
          bind:value={extension}
          oninput={reset}
        />
      {/if}
      <button
        class="toolbar-control"
        type="submit"
        disabled={busy || (kind === 'extension' && !extension.trim())}
      >
        Find
      </button>
    </div>
  </form>
  <div class="filter-scroll" bind:this={scroll}>
    <table class="file-tree filter-table" aria-label="Matching files">
      <thead><tr><th scope="col">Name</th><th scope="col">Path</th></tr></thead>
      <tbody>
        {#each rows as file (file.id)}
          <tr class="filter-result" oncontextmenu={(event) => oncontext(event, file)}>
            <td title={file.name}>
              <button
                type="button"
                class="filter-file"
                onclick={(event) => oncontext(event, file)}
                onkeydown={(event) => {
                  if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
                    oncontext(event, file);
                }}
              >
                {file.name}
              </button>
            </td>
            <td title={file.path}>{file.path}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <div class="filter-footer">
    <span role="status">
      {error ||
        (busy && !rows.length
          ? 'Searching…'
          : rows.length
            ? `${numberLabel(offset + 1)}–${numberLabel(offset + rows.length)}`
            : searched
              ? 'No matching files'
              : '')}
    </span>
    {#if rows.length && !done}
      <button class="toolbar-control" type="button" disabled={busy} onclick={() => load(false)}>
        Next results
      </button>
    {/if}
  </div>
</section>
