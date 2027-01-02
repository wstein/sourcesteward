<!-- The filter line of the Task log, under the head line. The address holds what is set. -->
<script lang="ts">
    import ScopeToggle from "./ScopeToggle.svelte";
    import { LOG_STATES, NO_FILTER, type Filter } from "./log.ts";
    import { formatLog } from "./route.ts";

    let { filter }: { filter: Filter } = $props();

    // Replaced while typing, so that Back leaves the page.
    function choose(next: Filter) {
        history.replaceState(null, "", formatLog(next));
        dispatchEvent(new HashChangeEvent("hashchange"));
    }
</script>

<div class="bar-row log-filter" role="search" aria-label="Filter">
    <label class="log-search">Filter <input type="search" value={filter.q} placeholder="Title, ID, holder, last Record" aria-label="Filter by text" oninput={event => choose({ ...filter, q: event.currentTarget.value })} /></label>
    <span class="log-days">
        <label>from <input type="date" value={filter.since} aria-label="From this day" onchange={event => choose({ ...filter, since: event.currentTarget.value })} /></label>
        <label>to <input type="date" value={filter.until} aria-label="Up to this day" onchange={event => choose({ ...filter, until: event.currentTarget.value })} /></label>
    </span>
    <div class="log-states" role="group" aria-label="State">
        {#each LOG_STATES as [key, label]}
            <button type="button" aria-pressed={filter.state === key} title={key === "on-stream" ? "Also Tasks whose Records are on the Stream as copies with other IDs" : undefined} onclick={() => choose({ ...filter, state: filter.state === key ? "" : key })}>{label}</button>
        {/each}
    </div>
    <!-- Starred is a mark of this browser, not a state: it narrows together with one. The three break a line together,
         so that none of them stands alone. -->
    <span class="log-marks">
        <button type="button" class="star-filter" aria-pressed={!!filter.starred} onclick={() => choose({ ...filter, starred: !filter.starred })}>Starred</button>
        <button type="button" onclick={() => choose(NO_FILTER)}>Clear</button>
        <ScopeToggle />
    </span>
</div>
