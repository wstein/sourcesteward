<script lang="ts">
    import Copy from "./Copy.svelte";
    import { COLORS, reference } from "./backlog.ts";
    let { number, href }: { number: number; href?: string } = $props();
    const label = $derived("W" + number);
</script>
<span class="wi-copy"><Copy value={reference(number)} label="Copy {reference(number)}" chip>
    <svelte:element this={href ? "a" : "span"} class="wi-chip" style:background={COLORS[number % 12]} {href} title={reference(number)}>{label.slice(0, -1)}<span class="chip-last">{label.slice(-1)}</span></svelte:element>
</Copy></span>
<style>
    .wi-copy { display: inline-flex; flex: none; }
    .wi-copy :global(.copy-icon) { color: white; }
    @media (hover: none) { .wi-copy :global(.copy-icon) { color: var(--ink); } }
    .wi-chip { display: inline-block; flex: none; min-width: 3.2rem; padding: 0 .45rem; border: 1px solid transparent; border-radius: .8rem; color: white; font: 600 .78rem/1.6 ui-monospace, monospace; text-align: center; text-decoration: none; white-space: nowrap; }
</style>
