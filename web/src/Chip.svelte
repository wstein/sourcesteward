<!-- The chip of a Task with its copy sign; the last letter gives way to the sign. -->
<script lang="ts">
    import Copy from "./Copy.svelte";
    import { series } from "./model.ts";

    let { id, short, href, title, abandoned = false }:
        { id: string; short: string; href?: string; title?: string; abandoned?: boolean } = $props();
    const colour = $derived(series(id));
</script>

{#if abandoned}<span class="sr-only">abandoned</span>{/if}<Copy value={id} label="Copy the Task ID" chip>
    <svelte:element this={href ? "a" : "span"} class="change-id" data-series data-abandoned={abandoned || undefined} data-closed={abandoned || undefined}
        style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%" {href} {title}>{short.slice(0, -1)}<span class="chip-last">{short.slice(-1)}</span></svelte:element>
</Copy>
