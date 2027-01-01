<!-- The Task log: every Task of the served repositories, filtered in the browser. A row opens the Task page. -->
<script lang="ts">
    import type { Overview, WebEnds } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import { focus } from "./focus.svelte.ts";
    import { folds } from "./folds.svelte.ts";
    import { clock, day, dayTime, ended, log, LOGGED, onDemand, withEnds, type Filter, type Group } from "./log.ts";
    import { counted, countWhenSeen } from "./counts.svelte.ts";
    import { number, numbers, partial, people, series } from "./model.ts";
    import { format, address } from "./route.ts";
    import Signs from "./Signs.svelte";
    import Subject from "./Subject.svelte";

    let { overview, filter }: { overview: Overview; filter: Filter } = $props();

    const PAGE = 200;
    let limit = $state(PAGE);
    // Another filter starts with the first page again.
    $effect(() => { void [filter.q, filter.state, filter.since, filter.until]; limit = PAGE; });
    // When the ended Tasks ended: asked for here, the overview does not carry it.
    let ends = $state<WebEnds["ends"]>([]);
    $effect(() => {
        void overview;
        fetch("/api/v1/ends", { cache: "no-store" })
            .then(answer => answer.ok ? answer.json() : Promise.reject(answer.status))
            .then((found: WebEnds) => { ends = found.ends; })
            .catch(() => { /* the rows keep the day of their youngest Record */ });
    });
    const groups = $derived(log(withEnds(overview, ends), filter));
    const several = $derived(overview.repositories.length > 1);
    // Abandoned starts closed; asked for by the filter it is open.
    let opened = $state(false);
    const open = (group: Group) => group.key === "abandoned"
        ? opened || filter.state === "abandoned" : folds.open("log:" + group.key);
    function toggle(group: Group) {
        if (group.key === "abandoned") opened = !opened;
        else folds.toggle("log:" + group.key);
    }

    // Rows of the open groups up to the limit, each under the heading of its day.
    const shown = $derived.by(() => {
        let left = limit;
        return groups.map(group => {
            const entries = open(group) ? group.entries.slice(0, left) : [];
            left -= entries.length;
            let last = "";
            const lines = entries.map(entry => {
                const heading = day(dayTime(entry.task));
                const first = heading !== last;
                last = heading;
                return { entry, heading: first ? heading : "" };
            });
            return { group, lines };
        });
    });
    const hidden = $derived(groups.filter(open).reduce((sum, group) => sum + group.entries.length, 0)
        - shown.reduce((sum, part) => sum + part.lines.length, 0));
</script>

<div class="log" data-several={several ? "" : undefined}>
<div class="log-grid">
    <h1 class="sr-only">Tasks</h1>
    {#each shown as { group, lines } (group.key)}
        <section>
            <h2><button type="button" class="fold" aria-expanded={open(group)} onclick={() => toggle(group)}>{open(group) ? "▾ " : "▸ "}{group.title} ({group.entries.length})</button></h2>
            {#if lines.length}
                <ul class="log-rows">
                    {#each lines as { entry, heading } (entry.repo.key + "/" + entry.task.id)}
                        {const task = $derived(entry.task)}
                        {const state = $derived(LOGGED[task.state])}
                        {const key = $derived(entry.repo.key + "/" + task.id + "/" + task.record)}
                        {const over = $derived(onDemand(task))}
                        {const work = $derived(over ? counted(key) : task.work)}
                        {const files = $derived(work?.files)}
                        {const none = $derived(work?.added === 0 && work?.removed === 0)}
                        {const rest = $derived(!over && partial(work) ? "+?" : "")}
                        {const said = $derived(numbers(over && work ? { ...task, work: { ...work, unsaved: 0, unassigned: 0 } } : task))}
                        {const colour = $derived(series(task.id))}
                        {const at = $derived(dayTime(task))}
                        {const title = $derived(task.title ?? "Not readable")}
                        {const marked = $derived(focus.has(task.id))}
                        {#if heading}<li class="log-day">{heading}</li>{/if}
                        <li class="log-row" data-series style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%" {@attach countWhenSeen(over && !work ? { key, source: address({ repo: entry.repo.key, task: task.id }) + "/numbers" } : null)}>
                            <span class="log-time" title={at === null ? "Time unknown" : new Date(at * 1000).toLocaleString()}>{clock(at)}</span>
                                <span class="log-head">
                                    <span class="change-id" data-series data-closed={task.state === "abandoned"}>{task.short}</span>
                                    <a class="log-title" href={format({ repo: entry.repo.key, task: task.id, tab: "records", commit: null })} title={title + "\nStream " + (task.stream ?? "unknown")}><Subject {title} /></a>
                                    <Copy value={task.id} label="Copy the Task ID" />
                                </span>
                                {#if several}<span class="log-repo" title={entry.repo.name}>{entry.repo.name}</span>{/if}
                                <span class="log-state"><span class="change-review-badge" data-status-tone={state.tone} title={state.hint ?? state.label}>{state.badge}</span>{#if task.copied}<span class="log-copies" title="Its Records are on the Stream as copies with other IDs.">copies</span>{/if}</span>
                                <span class="log-record">
                                    {#if task.record}<code title="Youngest Record {task.record}">{task.record.slice(0, 8)}</code><Copy value={task.record} label="Copy the Record ID" />{:else}–{/if}
                                </span>
                                <span class="log-count" title={said[0]} aria-label={said[0]}><svg viewBox="0 0 14 12" width="12" height="11" aria-hidden="true"><path d="M0 6h4m6 0h4M10 6a3 3 0 1 0-6 0a3 3 0 1 0 6 0" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{task.records ?? (task.state === "planned" ? 0 : "?")}{rest}{#if work?.unassigned}<span class="change-unsaved">+{work.unassigned}</span>{/if}</span>
                                <span class="log-files" title={said[1]} aria-label={said[1]}><svg viewBox="0 0 12 14" width="9" height="11" aria-hidden="true"><path d="M1 1h6l4 4v8H1z M7 1v4h4" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{number(work === null ? undefined : files)}{rest}{#if work?.unsaved}<span class="change-unsaved">+{work.unsaved}</span>{/if}</span>
                                <span class="log-lines" title={said[2]} aria-label={said[2]}>{#if none && !rest}+/−0{:else}<span class={work?.added == null ? "" : "add"}>+{number(work === null ? undefined : work.added)}</span>/<span class={work?.removed == null ? "" : "del"}>−{number(work === null ? undefined : work.removed)}</span>{rest}{/if}</span>
                                <span class="log-person" title={people(task)}><Signs {task} words={people(task)} /><span>{task.holder ?? task.finished_by ?? ""}</span></span>
                                <button type="button" class="focus-star" aria-pressed={marked} aria-label={(marked ? "Remove from focus: " : "Add to focus: ") + task.short} title={marked ? "Remove from focus" : "Add to focus"} onclick={() => focus.toggle(task.id)}>
                                    <svg class="focus-star-icon" viewBox="0 0 16 16" aria-hidden="true"><path class="focus-star-shape" d="M8 1.2 L10.1 5.7 L15 6.3 L11.4 9.7 L12.3 14.6 L8 12.2 L3.7 14.6 L4.6 9.7 L1 6.3 L5.9 5.7 Z" /></svg>
                                </button>
                        </li>
                    {/each}
                </ul>
            {/if}
        </section>
    {:else}
        <p class="side-note log-wide">{filter.q || filter.state || filter.since || filter.until ? "No Task matches the filter." : "No Tasks."}</p>
    {/each}
</div>
    {#if hidden > 0}
        <button type="button" onclick={() => { limit += PAGE; }}>Older Tasks ({hidden})</button>
    {/if}
    {#each overview.repositories.filter(repo => repo.problem) as repo (repo.key)}
        <p class="side-note wait-warning" role="status">{repo.name}: {repo.problem}</p>
    {/each}
</div>
