<!-- Waits for you, Active Work, Repositories. The server says what is true; this page orders and draws it. -->
<script lang="ts">
    import { onMount } from "svelte";
    import type { Overview } from "./api.gen.ts";
    import Fold from "./Fold.svelte";
    import { folds } from "./folds.svelte.ts";
    import { entries, groups, ORDERS, rowKey, unavailable, type Order } from "./model.ts";
    import Repos from "./Repos.svelte";
    import Row from "./Row.svelte";

    const ORDER_KEY = "stw-overview-order";
    const remembered = (): Order => {
        try {
            const found = localStorage.getItem(ORDER_KEY);
            return ORDERS.some(([key]) => key === found) ? found as Order : "state";
        } catch { return "state"; }
    };

    let overview = $state<Overview | null>(null);
    let trouble = $state("");
    // Set while the page could not be drawn: draws it again from the next answer.
    let redraw: (() => void) | null = null;
    let order = $state(remembered());
    let now = $state(Date.now());

    const work = $derived(overview ? entries(overview) : []);
    const grouped = $derived(groups(work, order, now));

    function choose(next: Order) {
        order = next;
        try { localStorage.setItem(ORDER_KEY, next); } catch { /* not remembered */ }
    }

    let reading = 0;
    async function read() {
        const mine = ++reading;
        try {
            const answer = await fetch("/api/v1/overview", { cache: "no-store" });
            if (!answer.ok) throw new Error(String(answer.status));
            const found: Overview = await answer.json();
            // A slower, older answer must not replace a newer one.
            if (mine !== reading) return;
            overview = found;
            trouble = "";
            redraw?.();
        } catch (error) {
            if (mine === reading) trouble = String(error);
        }
        now = Date.now();
    }

    onMount(() => {
        let events: EventSource | null = null;
        // A hidden page asks nothing; shown again, the first event makes it read at once.
        const listen = () => {
            events?.close();
            events = null;
            if (document.hidden) return;
            events = new EventSource("/api/v1/events");
            events.addEventListener("changed", read);
            events.onerror = () => { trouble = "no events"; };
        };
        document.addEventListener("visibilitychange", listen);
        listen();
        read();
        const clock = setInterval(() => { now = Date.now(); }, 30000);
        return () => {
            clearInterval(clock);
            document.removeEventListener("visibilitychange", listen);
            events?.close();
        };
    });
</script>

{#if trouble}
    <p class="side-note wait-warning" role="status">stw serve does not answer ({trouble}){overview ? "; this is what it said before" : ""}.</p>
{/if}
<svelte:boundary onerror={(_, reset) => { redraw = () => { redraw = null; reset(); }; }}>
{#if !overview}
    {#if !trouble}<p class="side-note" role="status">Reading…</p>{/if}
{:else}
    <section class="waits">
        <Fold id="waits" title="Waits for you">
            <details class="side-note">
                <summary>Some data is not available yet</summary>
                <p>stw records none of this for Tasks: {unavailable(overview.unavailable)}.</p>
            </details>
        </Fold>
    </section>
    <Fold id="work" title="Active Work · {work.length}">
        {#snippet extra()}
            <div class="side-order" role="group" aria-label="Order of the active work">
                {#each ORDERS as [key, label]}
                    <button type="button" class="side-order-button" aria-pressed={order === key} onclick={() => choose(key)}>{label}</button>
                {/each}
            </div>
        {/snippet}
        <ul>
            {#each grouped as group (order + group.key)}
                {const id = $derived("group:" + order + ":" + group.key)}
                <li class="side-group">
                    <div class="side-group-head">
                        <button type="button" class="fold" aria-expanded={folds.open(id)} onclick={() => folds.toggle(id)}>
                            <span class="side-group-name">{folds.open(id) ? "▾ " : "▸ "}{group.title}</span>
                            <span class="side-count">{group.entries.length}</span>
                        </button>
                    </div>
                    {#if folds.open(id)}
                        <ul>
                            {#each group.entries as entry (rowKey(entry))}
                                <Row {entry} {now} />
                            {/each}
                        </ul>
                    {/if}
                </li>
            {:else}
                <li class="side-group"><span class="side-note">No open Tasks.</span></li>
            {/each}
        </ul>
    </Fold>
    <Fold id="repos" title="Repositories" count={overview.repositories.length}>
        <Repos repos={overview.repositories} />
    </Fold>
    <p class="side-note version">stw {overview.version}</p>
{/if}
    {#snippet failed(error)}
        <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
    {/snippet}
</svelte:boundary>
