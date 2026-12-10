<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from './api';
  import Icon from './Icon.svelte';
  import { formatBytes, type TreeNode } from './types';

  let roots = $state<TreeNode[]>([]);
  let branches = $state<Record<string, TreeNode[]>>({});
  let expanded = $state<Record<string, boolean>>({});
  let pending = $state<Record<string, boolean>>({});
  let loading = $state(true);
  let error = $state('');

  async function loadRoots() {
    loading = true;
    error = '';
    try {
      roots = await api.treeChildren(null);
    } catch (failure) {
      error = String(failure);
    } finally {
      loading = false;
    }
  }

  async function toggle(node: TreeNode) {
    const path = node.path;
    if (pending[path]) return;
    if (expanded[path]) {
      expanded[path] = false;
      return;
    }
    if (branches[path]) {
      expanded[path] = true;
      return;
    }
    pending[path] = true;
    error = '';
    try {
      branches[path] = await api.treeChildren(path);
      expanded[path] = true;
    } catch (failure) {
      error = String(failure);
    } finally {
      pending[path] = false;
    }
  }

  onMount(() => {
    void loadRoots();
  });
</script>

{#snippet rows(nodes: TreeNode[])}
  <ul>
    {#each nodes as node (node.path)}
      <li>
        {#if node.kind === 'folder'}
          <button
            class="tree-row"
            type="button"
            aria-expanded={expanded[node.path] ?? false}
            disabled={pending[node.path]}
            onclick={() => toggle(node)}
            title={node.path}
          >
            <Icon name={expanded[node.path] ? 'down' : 'right'} size={14} />
            <Icon name="folder" size={16} />
            <span class="tree-name">{node.name}</span>
            <span class="tree-size">
              {pending[node.path] ? 'Loading…' : formatBytes(node.size_bytes)}{node.complete
                ? ''
                : ' · Partial'}
            </span>
          </button>
          {#if expanded[node.path]}
            {#if branches[node.path]?.length}
              {@render rows(branches[node.path])}
            {:else}
              <p class="tree-empty">No cataloged items here</p>
            {/if}
          {/if}
        {:else}
          <div class="tree-row leaf" title={node.path}>
            <Icon name={node.kind === 'installation' ? 'game' : 'file'} size={16} />
            <span class="tree-name">{node.name}</span>
            <span class="tree-size">
              {formatBytes(node.size_bytes)}{node.complete ? '' : ' · Partial'}
            </span>
          </div>
        {/if}
      </li>
    {/each}
  </ul>
{/snippet}

<section class="file-panel" aria-label="File tree">
  <div class="tree-body">
    {#if error}<p class="tree-message" role="alert">{error}</p>{/if}
    {#if loading}
      <p class="tree-message" role="status">Loading folders…</p>
    {:else if roots.length}
      {@render rows(roots)}
    {:else if error}
      <button class="tree-message" onclick={loadRoots}>Retry</button>
    {:else}
      <p class="tree-message">No catalog roots available</p>
    {/if}
  </div>
</section>

<style>
  .tree-body {
    overflow: auto;
    padding: 8px;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li > ul {
    padding-inline-start: 20px;
  }
  .tree-row {
    display: flex;
    align-items: center;
    width: 100%;
    min-height: 36px;
    gap: 8px;
    padding: 4px 8px;
    text-align: left;
    color: #d3dbdf;
    transition: none;
  }
  button.tree-row:hover {
    background: #232a2e;
  }
  .leaf {
    padding-inline-start: 30px;
  }
  .tree-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tree-size {
    flex-shrink: 0;
    font-variant-numeric: tabular-nums;
    color: #a4b1b8;
  }
  .tree-empty,
  .tree-message {
    padding: 8px 16px;
    color: #a4b1b8;
  }
</style>
