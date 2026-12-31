<!-- The heading of a section: one button, its state remembered in this browser. -->
<script lang="ts">
    import type { Snippet } from "svelte";
    import { folds } from "./folds.svelte.ts";

    let { id, title, count, extra, end, children }: {
        id: string; title: string; count?: number; extra?: Snippet; end?: Snippet; children: Snippet;
    } = $props();
    const open = $derived(folds.open(id));
</script>

<header class="side-head">
    <button type="button" class="side-list-toggle fold" aria-expanded={open} onclick={() => folds.toggle(id)}>
        <span>{open ? "▾ " : "▸ "}</span><strong>{title}</strong>
        {#if count !== undefined}<span class="side-count">{count}</span>{/if}
    </button>
    {#if open && extra}{@render extra()}{/if}
    {#if end}{@render end()}{/if}
</header>
{#if open}{@render children()}{/if}
