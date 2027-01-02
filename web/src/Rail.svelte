<!-- The railroad beside the list of Tasks, drawn over the room the list leaves for it. It measures where the rows are,
     so a line runs on through the headings of groups and days. Rows say all of it in words: it is not read out. -->
<script lang="ts">
    import { guide, rail, tracks, type RailRow, type RailSize } from "./graph.ts";
    import { series } from "./model.ts";
    import Sign from "./Sign.svelte";

    let { rows, repos, size, lit, ids, titles, onhover, onpick }: {
        rows: RailRow[]; repos: number; size: RailSize; lit: string | null;
        /** The Task ID of each row, for its colour, and what a tap on its place says. */
        ids: string[]; titles: string[];
        onhover: (key: string | null) => void; onpick: (key: string) => void;
    } = $props();

    let places = $state<{ y: number; height: number }[]>([]);
    let height = $state(0);
    // The rows move with the width, a fold, a filter or a late number.
    function measure(node: SVGSVGElement) {
        const body = node.parentElement!;
        let frame = 0;
        const read = () => {
            frame = 0;
            const found = [...body.querySelectorAll<HTMLElement>(".log-row")];
            places = found.map(row => ({ y: row.offsetTop + row.offsetHeight / 2, height: row.offsetHeight }));
            height = body.offsetHeight;
        };
        const soon = () => { frame ||= requestAnimationFrame(read); };
        const sized = new ResizeObserver(soon);
        sized.observe(body.querySelector(".log-grid")!);
        const changed = new MutationObserver(soon);
        changed.observe(body.querySelector(".log-grid")!, { childList: true, subtree: true });
        read();
        return () => { sized.disconnect(); changed.disconnect(); cancelAnimationFrame(frame); };
    }

    const plan = $derived(rail(rows, repos));
    // Nothing is drawn while the rows and their places are not of the same list.
    const drawn = $derived(places.length === rows.length ? tracks(rows, plan, places, size) : null);
    const thin = $derived(size.step < 8);
    const stroke = $derived(size.step >= 10 ? 1.5 : size.step < 2 ? .7 : thin ? 1 : 1.25);
    // Only a row with a line of its own is stressed.
    const picked = $derived(rows.findIndex((row, index) => row.key === lit && plan.under[index] !== undefined));
    function hue(index: number) {
        const colour = series(ids[index]);
        // Close lanes: every second one darker, so that neighbours of one hue still differ.
        const lightness = thin && plan.col[index] % 2 ? colour.lightness * .62 : colour.lightness;
        return "--series-hue:" + colour.hue + ";--series-lightness:" + lightness + "%";
    }
    // A dotted guide from each sign to the colour bar at the start of its row; none where the sign is at the edge.
    const guides = $derived(drawn ? rows.flatMap((row, index) => {
        const d = row.node === "none" ? null : guide(drawn.x(plan.col[index]), size.width + 4, places[index].y);
        return d === null ? [] : [{ key: row.key, index, d }];
    }) : []);
    // The stressed line is drawn over the others.
    const ordered = $derived(drawn ? [...drawn.found].sort((a, b) => Number(a.of === picked) - Number(b.of === picked)) : []);
</script>

<svg class="record-graph rail" width={size.width} {height} aria-hidden="true" {@attach measure}>
    {#if drawn}
        {#each guides as guide (guide.key)}
            <path d={guide.d} class="rail-guide" data-series style={hue(guide.index)} data-lit={guide.key === lit ? "" : undefined} />
        {/each}
        {#each ordered as track (track.kind + track.d + track.of)}
            <path d={track.d} class="rail-{track.kind} {track.kind === "head" ? "record-arrow" : ""}"
                data-series={track.of === undefined ? undefined : ""} style={track.of === undefined ? undefined : hue(track.of)}
                style:stroke-width={track.kind === "head" || track.of === picked ? null : stroke}
                data-of={track.of === undefined ? undefined : rows[track.of].key}
                data-lit={track.of !== undefined && track.of === picked ? "" : undefined}
                data-dim={picked >= 0 && track.of !== undefined && track.of !== picked ? "" : undefined} />
        {/each}
        {#each rows as row, index (row.key)}
            {#if row.node !== "none"}
                {const x = $derived(drawn!.x(plan.col[index]))}
                {const y = $derived(places[index].y)}
                {const own = $derived(row.node === "task" || row.node === "unknown")}
                <g data-row={row.key} data-series={row.node === "task" ? "" : undefined} style={row.node === "task" ? hue(index) : undefined}
                    data-dim={picked >= 0 && (own || row.node === "planned") && index !== picked ? "" : undefined}>
                    {#if row.node === "stream"}<rect class="rail-rim" x={x - 4} y={y - 4} width="8" height="8" />
                    {:else if own || row.node === "planned"}<path class="rail-rim" d="M{x} {y - 5}l5 5-5 5-5-5z" />{/if}
                    <Sign kind={row.node} {x} {y} />
                    {#if row.node === "task" && row.tip}<Sign kind="tip" {x} {y} />{/if}
                </g>
            {/if}
        {/each}
        <!-- A tap on the place of a row in the graph stresses its line; everything else of the row is as before. -->
        {#each rows as row, index (row.key)}
            {#if plan.under[index] !== undefined}
                <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions (by keyboard the
                     focus in the row stresses the line) -->
                <rect class="rail-hit" data-hit={row.key} x="0" y={places[index].y - places[index].height / 2} width={size.width} height={places[index].height}
                    onclick={() => onpick(row.key)} onpointerenter={() => onhover(row.key)} onpointerleave={() => onhover(null)}><title>{titles[index]}</title></rect>
            {/if}
        {/each}
    {/if}
</svg>
