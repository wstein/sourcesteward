<!-- The two lines under the navigation of the Records page: filter, which Records to show and where to jump. -->
<script lang="ts">
    import ScopeToggle from "./ScopeToggle.svelte";
    import { formatRecords, SHOWS, type RecordsRoute } from "./route.ts";

    let { at, jumps }: { at: RecordsRoute; jumps: { name: string; record: string }[] } = $props();

    // Replaced while typing, so that Back leaves the page.
    function choose(next: Partial<RecordsRoute>) {
        history.replaceState(null, "", formatRecords({ ...at, ...next }));
        dispatchEvent(new HashChangeEvent("hashchange"));
    }
    function jump(record: string) {
        const row = document.getElementById("record-" + record);
        if (row) row.scrollIntoView({ block: "center" });
        // Not in the part that is listed: its own page.
        else location.hash = formatRecords({ ...at, record });
    }
</script>

<div class="bar-row log-filter records-filter" role="search" aria-label="Filter">
    <label>Filter <input type="search" value={at.q} placeholder="Subject, author, ID, Task" aria-label="Filter by text" oninput={event => choose({ q: event.currentTarget.value })} /></label>
    <span class="log-days">
        <label>from <input type="date" value={at.since} aria-label="From this day" onchange={event => choose({ since: event.currentTarget.value })} /></label>
        <label>to <input type="date" value={at.until} aria-label="Up to this day" onchange={event => choose({ until: event.currentTarget.value })} /></label>
    </span>
    <span class="log-marks">
        <button type="button" onclick={() => choose({ q: "", since: "", until: "" })}>Clear</button>
        <ScopeToggle />
    </span>
</div>
<div class="bar-row log-filter records-show">
    <span>Show</span>
    <div class="log-states" role="group" aria-label="Show">
        {#each SHOWS as [key, label]}
            <button type="button" aria-pressed={at.show === key} onclick={() => choose({ show: key })}>{label}</button>
        {/each}
    </div>
    {#if jumps.length}
        <span class="records-go">Go to</span>
        <div class="log-states" role="group" aria-label="Go to">
            {#each jumps as to (to.name)}<button type="button" onclick={() => jump(to.record)}>{to.name}</button>{/each}
        </div>
    {/if}
</div>
