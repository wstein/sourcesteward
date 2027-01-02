<script lang="ts">
    import type { Overview, WebWorkItems } from "./api.gen.ts";
    import { filtered, formatBacklog, usableItems, type BacklogRoute } from "./backlog.ts";
    import WorkChip from "./WorkChip.svelte";
    import WorkItem from "./WorkItem.svelte";
    let { at, repo, overview, version }: { at: BacklogRoute; repo: string; overview: Overview | null; version: number } = $props();
    let page = $state<WebWorkItems | null>(null), trouble = $state("");
    let lastSource = "";
    $effect(() => {
        const source = repo, _ = version;
        let stale = false;
        if (source !== lastSource) { page = null; lastSource = source; }
        trouble = "";
        if (!source) return;
        fetch("/api/v1/work-items/" + source, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error("stw serve could not read this backlog.");
            const found: unknown = await answer.json();
            if (!usableItems(found)) throw new Error("stw serve answered in another form; reload the page.");
            if (!stale) page = found;
        }).catch(error => { if (!stale) trouble = String(error.message); });
        return () => { stale = true; };
    });
    const rows = $derived(filtered(page?.items ?? [], at));
    const context = $derived(overview?.repositories.find(item => item.key === repo)?.name);
    // Filters replace the current address, as on Tasks; Back leaves the page.
    const update = (patch: Partial<BacklogRoute>) => {
        history.replaceState(null, "", formatBacklog({ ...at, ...patch, number: null }));
        dispatchEvent(new HashChangeEvent("hashchange"));
    };
</script>
{#if !overview}<p class="side-note" role="status">Reading backlog…</p>
{:else if !repo}
    <section class="backlog"><h1>Backlog</h1><p class="side-note">{at.repo ? "This repository is not served here. Choose a repository to read its fixed place of work items." : "Choose a repository to read its fixed place of work items."}</p>
        <ul class="choose-repo">{#each overview?.repositories ?? [] as item}<li><a href={formatBacklog({ ...at, repo: item.key, number: null })}>{item.name}</a></li>{/each}</ul>
    </section>
{:else if at.number}
    {#key repo + "/" + at.number}<WorkItem {at} {repo} {version} />{/key}
{:else}
    <section class="backlog" aria-labelledby="backlog-heading">
        <header class="backlog-head"><div><p class="eyebrow">Work items{context ? " · " + context : ""}</p><h1 id="backlog-heading">Backlog</h1></div>
            {#if page?.items}<p class="total">{rows.length} <span>of {page.items.length}</span></p>{/if}
        </header>
        <div class="backlog-filter">
            <label class="search"><span class="sr-only">Search work items</span><input type="search" placeholder="Search ID, title or description" value={at.q} oninput={event => update({ q: event.currentTarget.value })} /></label>
            <div class="states" role="group" aria-label="Work item state">{#each ["open", "closed", "all"] as state}<button type="button" aria-pressed={at.state === state} onclick={() => update({ state: state as BacklogRoute["state"] })}>{state === "all" ? "All" : state === "open" ? "Open" : "Closed"}</button>{/each}</div>
        </div>
        {#if trouble}<p class="wait-warning" role="status">{trouble}</p>{/if}
        {#if !page}<p class="side-note" role="status">Reading backlog…</p>
        {:else if page.problem}<p class="wait-warning source-problem" role="status">{page.problem}</p>
        {:else if !page.items?.length}<p class="empty">No work items yet.</p>
        {:else if !rows.length}<p class="empty">No work item matches this search and state. <button type="button" onclick={() => update({ q: "", state: "all" })}>Clear filters</button></p>
        {:else}
            <div class="list-head" aria-hidden="true"><span>Work item</span><span>State</span><span>Priority</span></div>
            <ul class="wi-list">
                {#each rows as item (item.number)}
                    {const href = $derived(formatBacklog({ ...at, repo, number: item.number }))}
                    <li class="wi-row" data-closed={item.state === "closed"}>
                        <div class="item-main"><WorkChip number={item.number} {href} /><a class="item-title" {href}>{item.title ?? "Not readable"}</a>{#if item.problem}<span class="wait-warning">{item.problem}</span>{/if}</div>
                        <span class="item-state" data-closed={item.state === "closed"}>{item.state ?? "Unknown"}</span><span class="priority" data-priority={item.priority}>{item.priority ?? "?"}</span>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>
{/if}
<style>
    .backlog { max-width: 76rem; padding: 1.5rem 1.6rem 3rem; } .backlog-head { display: flex; align-items: end; justify-content: space-between; gap: 1rem; margin-bottom: 1.4rem; }
    .eyebrow { color: var(--muted); font-size: .75rem; letter-spacing: .06em; text-transform: uppercase; margin: 0 0 .35rem; } h1 { margin: 0; font-size: 1.9rem; font-weight: 650; letter-spacing: -.025em; }
    .total { color: var(--ink); margin: 0 0 .1rem; font: 1.25rem ui-monospace, monospace; white-space: nowrap; } .total span { color: var(--muted); font-size: .8rem; }
    .backlog-filter { display: flex; align-items: center; gap: 1rem; margin-bottom: 1.5rem; flex-wrap: wrap; } .search { flex: 1; min-width: 12rem; } input { width: 100%; font: inherit; background: var(--card); color: var(--ink); border: 1px solid var(--line); border-radius: .4rem; padding: .6rem .75rem; }
    .states { display: flex; gap: .35rem; } :global(#task) .states button { background: var(--card); font-size: .82rem; padding: .5rem .7rem; border-color: var(--line); } :global(#task) .states button[aria-pressed="true"] { box-shadow: none; background: var(--ink); color: var(--card); }
    .list-head { display: grid; grid-template-columns: minmax(0, 1fr) 5rem 4rem; gap: 1rem; padding: .5rem .65rem; color: var(--muted); font-size: .7rem; text-transform: uppercase; letter-spacing: .06em; }
    .wi-list { list-style: none; padding: 0; margin: 0; border-top: 1px solid var(--line); } .wi-row { display: grid; grid-template-columns: minmax(0, 1fr) 5rem 4rem; align-items: baseline; gap: 1rem; padding: .85rem .65rem; border-bottom: 1px solid var(--line); }
    .wi-row:hover { background: var(--card); } .item-main { display: flex; align-items: baseline; gap: .75rem; flex-wrap: wrap; min-width: 0; } .item-title { flex: 1; min-width: 10rem; overflow-wrap: anywhere; line-height: 1.5; text-decoration: none; color: var(--ink); } .item-title:hover { text-decoration: underline; }
    .item-state { font-size: .75rem; color: var(--branch-fg); text-transform: capitalize; } .item-state[data-closed="true"] { color: var(--muted); } .priority { font: .78rem ui-monospace, monospace; color: var(--muted); } .priority[data-priority="P0"], .priority[data-priority="P1"] { color: var(--ink); font-weight: 700; }
    .empty, .source-problem { padding: 1.5rem 0; } .empty button { margin-left: .4rem; }
    @media (max-width: 600px) { .backlog { padding: 1.1rem .75rem 2rem; } .backlog-filter { gap: .75rem; } .search { flex-basis: 100%; } .list-head { display: none; } .wi-row { grid-template-columns: 1fr auto; gap: .35rem .65rem; padding: .8rem .25rem; } .item-main { grid-column: 1 / -1; align-items: start; gap: .55rem; } .item-title { min-width: 0; } .item-state { margin-left: 0; } .priority { text-align: right; } h1 { font-size: 1.65rem; } }
</style>
