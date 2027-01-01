<!-- A title with its convention prefix, or as it is. -->
<script lang="ts">
    import { convention } from "./prefix.ts";

    let { title }: { title: string } = $props();
    const found = $derived(convention(title));
</script>

{#if found}<span class="kind" data-kind={found.kind} data-breaking={found.breaking || undefined}>{found.prefix}</span> {found.rest}{:else}{title}{/if}
