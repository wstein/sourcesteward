<!-- A sign of a graph, at a point of the drawing or of its legend. -->
<script lang="ts">
    import { SIGN_PATHS, type SignKind } from "./signs.ts";

    let { kind, x, y }: { kind: SignKind; x: number; y: number } = $props();
</script>

<g data-sign={kind} transform="translate({x} {y})">
    {#each SIGN_PATHS[kind] as [paint, d] (d)}<path class={paint} {d} />{/each}
</g>
