<!-- The Task log: every Task of the served repositories, filtered in the browser. A row opens the Task page. -->
<script lang="ts">
    import type { Overview, WebEnds } from "./api.gen.ts";
    import Chip from "./Chip.svelte";
    import Copy from "./Copy.svelte";
    import { focus } from "./focus.svelte.ts";
    import { folds } from "./folds.svelte.ts";
    import { marks } from "./lit.svelte.ts";
    import { rail, railSize } from "./graph.ts";
    import { limits, stated, titleAlone } from "./layout.ts";
    import { byKeyboard, clock, day, dayTime, ended, log, LOGGED, NO_FILTER, onDemand, placedAt, railRow, recordHint, stressed, listedRow, withEnds, type Filter, type Group } from "./log.ts";
    import { counted, countWhenSeen } from "./counts.svelte.ts";
    import { number, numbers, partial, people, rowKey, series, type Entry } from "./model.ts";
    import { address, format, formatRecords, records } from "./route.ts";
    import Rail from "./Rail.svelte";
    import Sign from "./Sign.svelte";
    import { SIGN_NAMES, type SignKind } from "./signs.ts";
    import Signs from "./Signs.svelte";
    import Subject from "./Subject.svelte";
    import { prefixed } from "./prefix.ts";
    import { scopes } from "./scopes.svelte.ts";

    let { overview, filter }: { overview: Overview; filter: Filter } = $props();

    const PAGE = 200;
    let limit = $state(PAGE);
    // Another filter starts with the first page again.
    $effect(() => { void [filter.q, filter.state, filter.since, filter.until, filter.starred]; limit = PAGE; });
    // When the ended Tasks ended: asked for here, the overview does not carry it.
    let ends = $state<WebEnds["ends"]>([]);
    $effect(() => {
        void overview;
        fetch("/api/v1/ends", { cache: "no-store" })
            .then(answer => answer.ok ? answer.json() : Promise.reject(answer.status))
            .then((found: WebEnds) => { ends = found.ends; })
            .catch(() => { /* the rows keep the day of their youngest Record */ });
    });
    const groups = $derived(log(withEnds(overview, ends), filter, focus.has));
    const several = $derived(overview.repositories.length > 1);
    // The column of prefixes is that of all Tasks, so that a filter does not move the titles.
    const titles = $derived(overview.repositories.flatMap(repo => repo.tasks.map(task => task.title ?? "")));
    // Narrower, first the names beside the signs leave; two lines only where one no longer holds the title.
    let room = $state(0);
    const touch = matchMedia("(hover: none)").matches;
    // The railroad is as wide as all Tasks need, so that a filter or a fold does not move the list.
    const railed = (entry: Entry) => railRow(entry, overview.repositories.findIndex(repo => repo.key === entry.repo.key));
    const all = $derived(log(withEnds(overview, ends), NO_FILTER).flatMap(group => group.entries.map(railed)));
    const widest = $derived(rail(all, overview.repositories.length));
    const size = $derived(railSize(widest.count, room > 0 && room < 600, widest.apart));
    const beside = $derived(groups.length ? size.width + 4 : 0);
    const layout = $derived(limits(room, overview, touch, beside));
    const two = $derived(layout.two);
    // Two lines give way at the widths of the list without the railroad; with it, less is left.
    const give = $derived(two && beside ? [640, 544, 510, several ? 352 : (touch ? 252 : 232) + stated(overview), 280, 170 + stated(overview)].flatMap((width, step) => room - beside < width ? [step + 1] : []).concat(titleAlone(room, beside, several) ? [7] : []).join(" ") : "");
    const tight = $derived(layout.tight);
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
                const heading = day(placedAt(entry));
                const first = heading !== last;
                last = heading;
                return { entry, heading: first ? heading : "" };
            });
            return { group, lines };
        });
    });
    // The rows of the railroad: those listed, in their order.
    const listed = $derived(shown.flatMap(part => part.lines.map(line => line.entry)));
    const drawn = $derived(listed.map(railed));
    const plan = $derived(rail(drawn, overview.repositories.length));
    // A line that ends open says in words what its Task stands on.
    const standing = $derived.by(() => {
        return new Map(listed.flatMap((entry, index) => {
            const base = entry.task.base;
            const words = !base ? "" : drawn[index].node === "unknown" ? SIGN_NAMES.unknown + ": " + base.commit.slice(0, 7)
                : plan.under[index] === null ? "Stands on " + base.commit.slice(0, 7) + (base.task ? ", which is not in this list" : ", whose Task is not known") : "";
            return words ? [[drawn[index].key, words] as const] : [];
        }));
    });
    // The legend names the signs that are drawn.
    const legend = $derived((["stream", "task", "planned", "tip", "unknown", "abandoned", "open"] as const).filter((kind: SignKind) =>
        kind === "open" ? plan.under.includes(null) : drawn.some(row => kind === "tip" ? row.node === "task" && row.tip : row.node === kind)));
    // The line that is stressed.
    let focused = $state<string | null>(null), hovered = $state<string | null>(null), picked = $state<string | null>(null);
    // The pointer on an entry of Active Work stresses its row as well.
    const lit = $derived(stressed(hovered, focused, picked)
        ?? listedRow(listed, marks.side));
    // Active Work stresses the entry of the stressed row.
    $effect(() => {
        marks.row = listedRow(listed, lit);
        return () => { marks.row = null; };
    });
    // Where nothing hovers, a tap on a row, beside its links and buttons, stresses it and a second one lets go.
    function tap(event: MouseEvent, key: string) {
        if (!touch || (event.target as Element).closest("a, button, [tabindex]")) return;
        picked = picked === key ? null : key;
    }
    const hidden = $derived(groups.filter(open).reduce((sum, group) => sum + group.entries.length, 0)
        - shown.reduce((sum, part) => sum + part.lines.length, 0));
</script>

<div class="log" data-scopes={scopes.full ? "" : undefined} data-several={several ? "" : undefined} data-two={two || undefined} data-tight={tight || undefined} bind:clientWidth={room}>
<div class="log-body" data-rail={beside ? "" : undefined} data-give={give || undefined} style:--rail="{beside}px">
<div class="log-grid" {@attach prefixed(titles)}>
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
                        {const proof = $derived(state.label + (task.copied ? ", as copies with other IDs" : ""))}
                        {const marked = $derived(focus.has(task.id))}
                        {#if heading}<li class="log-day">{heading}</li>{/if}
                        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (by keyboard the focus in the row stresses it) -->
                        <li class="log-row" data-lit={lit === rowKey(entry) ? "" : undefined} onclick={event => tap(event, rowKey(entry))} onpointerenter={event => { if (event.pointerType === "mouse") hovered = rowKey(entry); }} onpointerleave={() => { hovered = null; }}
                            onfocusin={event => { focused = byKeyboard(event.target) ? rowKey(entry) : null; }} onfocusout={() => { focused = null; }} data-series style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%" {@attach countWhenSeen(over && !work ? { key, source: address({ repo: entry.repo.key, task: task.id }) + "/numbers" } : null)}>
                            {#snippet ident()}
                                <span class="log-record">
                                    {#if task.record}<Copy value={task.record} label="Copy the Record ID"><a class="record-id" title={recordHint(task)} href={formatRecords({ ...records(entry.repo.key), record: task.record })}><code>{task.record.slice(0, 7)}</code></a></Copy>{:else}–{/if}
                                </span>
                            {/snippet}
                            {#snippet name()}<a class="log-title" href={format({ repo: entry.repo.key, task: task.id, tab: "records", commit: null })} title={[title, state.silent ? proof : "", "Stream " + (task.stream ?? "unknown"), standing.get(rowKey(entry)) ?? ""].filter(Boolean).join("\n")}><Subject {title} /></a>{/snippet}
                            {#snippet stated()}<span class="log-state">{#if state.silent}<span class="sr-only">{proof}</span>{:else}<span class="change-review-badge" data-status-tone={state.tone} title={state.hint ?? state.label}>{state.badge}</span>{/if}</span>{/snippet}
                            {#snippet chip()}<span class="log-task"><Chip id={task.id} short={task.short} abandoned={task.state === "abandoned"} /></span>{/snippet}
                            {#snippet count()}<span class="log-count" title={said[0]} aria-label={said[0]}><svg viewBox="0 0 14 12" width="12" height="11" aria-hidden="true"><path d="M0 6h4m6 0h4M10 6a3 3 0 1 0-6 0a3 3 0 1 0 6 0" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{task.records ?? (task.state === "planned" ? 0 : "?")}{rest}{#if work?.unassigned}<span class="change-unsaved">+{work.unassigned}</span>{/if}</span>{/snippet}
                            {#snippet sheets()}<span class="log-files" title={said[1]} aria-label={said[1]}><svg viewBox="0 0 12 14" width="9" height="11" aria-hidden="true"><path d="M1 1h6l4 4v8H1z M7 1v4h4" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{number(work === null ? undefined : files)}{rest}{#if work?.unsaved}<span class="change-unsaved">+{work.unsaved}</span>{/if}</span>{/snippet}
                            {#snippet changed()}<span class="log-lines" title={said[2]} aria-label={said[2]}>{#if none && !rest}+0/−0{:else}<span class={work?.added == null ? "" : "add"}>+{number(work === null ? undefined : work.added)}</span>/<span class={work?.removed == null ? "" : "del"}>−{number(work === null ? undefined : work.removed)}</span>{rest}{/if}</span>{/snippet}
                            {#snippet who()}<!-- svelte-ignore a11y_no_noninteractive_tabindex (the name has to be reachable by keyboard where it is hidden or cut) --><span class="log-person" title={people(task)} tabindex={two || tight ? 0 : undefined}><Signs {task} words={people(task)} /><span>{task.holder ?? task.finished_by ?? ""}</span></span>{/snippet}
                            {#snippet star()}
                                <button type="button" class="focus-star" aria-pressed={marked} aria-label={(marked ? "Remove star: " : "Star: ") + task.short} title={marked ? "Remove star" : "Star"} onclick={() => focus.toggle(task.id)}>
                                    <svg class="focus-star-icon" viewBox="0 0 16 16" aria-hidden="true"><path class="focus-star-shape" d="M8 1.2 L10.1 5.7 L15 6.3 L11.4 9.7 L12.3 14.6 L8 12.2 L3.7 14.6 L4.6 9.7 L1 6.3 L5.9 5.7 Z" /></svg>
                                </button>
                            {/snippet}
                            <span class="log-time" title={at === null ? "Time unknown" : new Date(at * 1000).toLocaleString()}>{clock(at)}</span>
                            {#if two}
                                <!-- The Record ID above the Task ID; the title has the second line to itself. Each part of the
                                     first line stands in a column of the whole list. -->
                                {@render ident()}
                                {#if several}<span class="log-repo" title={entry.repo.name}>{entry.repo.name}</span>{/if}
                                {@render stated()}{@render count()}{@render sheets()}{@render changed()}{@render who()}{@render star()}
                                {@render chip()}
                                <span class="log-second">{@render name()}</span>
                            {:else}
                                <span class="log-head">{@render ident()}{@render name()}</span>
                                {#if several}<span class="log-repo" title={entry.repo.name}>{entry.repo.name}</span>{/if}
                                {@render stated()}{@render star()}{@render count()}{@render chip()}{@render sheets()}{@render changed()}{@render who()}
                            {/if}
                        </li>
                    {/each}
                </ul>
            {/if}
        </section>
    {:else}
        <p class="side-note log-wide">{filter.q || filter.state || filter.since || filter.until || filter.starred ? "No Task matches the filter." : "No Tasks."}</p>
    {/each}
</div>
{#if beside}
    <Rail rows={drawn} repos={overview.repositories.length} {size} {lit} ids={listed.map(entry => entry.task.id)}
        titles={listed.map(entry => standing.get(rowKey(entry)) ?? "")}
        onhover={key => { hovered = key; }} onpick={key => { picked = picked === key ? null : key; }} />
{/if}
</div>
    {#if legend.length}
        <ul class="record-legend" aria-label="Legend">
            {#each legend as kind (kind)}
                <!-- Beside the planned Task, the open one shows the line that tells them apart. -->
                {const lined = $derived(kind === "task" && legend.includes("planned"))}
                <li><svg class="record-graph" width="12" height={lined ? 18 : 12} aria-hidden="true">{#if lined}<path d="M6 11v7" />{/if}{#if kind === "tip"}<Sign kind="task" x={6} y={6} />{/if}<Sign {kind} x={6} y={6} /></svg>{SIGN_NAMES[kind]}</li>
            {/each}
        </ul>
    {/if}
    {#if hidden > 0}
        <button type="button" onclick={() => { limit += PAGE; }}>Older Tasks ({hidden})</button>
    {/if}
    {#each overview.repositories.filter(repo => repo.problem) as repo (repo.key)}
        <p class="side-note wait-warning" role="status">{repo.name}: {repo.problem}</p>
    {/each}
</div>
