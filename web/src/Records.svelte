<!-- The Records of a repository as a graph, by day: Streams, branches, tags and Tasks on their Records. -->
<script lang="ts">
    import type { WebRecords, WebRecordRow } from "./api.gen.ts";
    import Commit from "./Commit.svelte";
    import Copy from "./Copy.svelte";
    import { lanes, type Lane } from "./graph.ts";
    import { series, TOOLS } from "./model.ts";
    import { formatRecords, SHOWS, type RecordsRoute } from "./route.ts";
    import { clock, day, dayTitle, when } from "./task.ts";

    let { at, version }: { at: RecordsRoute; version: number } = $props();

    const STEP = 200;
    let found = $state.raw<WebRecords | null>(null);
    let trouble = $state("");
    let limit = $state(STEP);
    let opened = $state("");

    const midnight = (text: string, days: number) => {
        const date = new Date(text + "T00:00:00");
        date.setDate(date.getDate() + days);
        return Math.floor(date.getTime() / 1000);
    };
    const query = $derived.by(() => {
        const wanted = new URLSearchParams({ show: at.show });
        if (at.q) wanted.set("q", at.q);
        if (at.since) wanted.set("since", String(midnight(at.since, 0)));
        if (at.until) wanted.set("until", String(midnight(at.until, 1)));
        return "/api/v1/records/" + at.repo + "?" + wanted;
    });

    $effect(() => {
        const from = query, most = limit, _ = version;
        let stale = false;
        // The answer comes in pieces of at most 500 rows.
        (async () => {
            let all: WebRecords | null = null;
            do {
                const start: number = all?.records.length ?? 0;
                const answer = await fetch(from + "&from=" + start + "&limit=" + Math.min(500, most - start), { cache: "no-store" });
                if (!answer.ok) throw new Error(answer.status === 404 ? "This repository is not here." : "Could not read the Records.");
                const part: WebRecords = await answer.json();
                if (stale) return;
                all = all ? { ...part, records: [...all.records, ...part.records] } : part;
                if (!part.records.length) break;
            } while (all.records.length < Math.min(most, all.total));
            found = all;
            trouble = "";
        })().catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });

    // A filtered list leaves out the commits between its rows, so it draws no lines.
    const filtered = $derived(!!(at.q || at.since || at.until));
    const graph: Lane[] = $derived(!found ? [] : filtered ? found.records.map(() => ({ col: 0, lines: [], width: 1 })) : lanes(found.records));
    const COL = 12, ROW = 28, MOST = 14;
    const width = $derived(Math.min(MOST, Math.max(1, ...graph.map(lane => lane.width))) * COL);
    const x = (col: number) => Math.min(col, MOST - 1) * COL + COL / 2;
    const path = (line: Lane["lines"][number]) => {
        const [top, end] = line.half === "top" ? [0, ROW / 2] : [ROW / 2, ROW];
        return "M" + x(line.from) + " " + top + (line.from === line.to ? "V" + end
            : "C" + x(line.from) + " " + (top + end) / 2 + " " + x(line.to) + " " + (top + end) / 2 + " " + x(line.to) + " " + end);
    };
    const heading = (rows: WebRecordRow[], index: number) =>
        !index || day(rows[index].time) !== day(rows[index - 1].time) ? dayTitle(day(rows[index].time)) : "";

    function choose(next: Partial<RecordsRoute>) {
        history.replaceState(null, "", formatRecords({ ...at, ...next }));
        dispatchEvent(new HashChangeEvent("hashchange"));
    }
    const record = (id: string) => formatRecords({ ...at, record: id });
</script>

<div class="bar-row log-filter" role="search" aria-label="Filter">
    <label>Filter <input type="search" value={at.q} placeholder="Subject, author, ID, Task" aria-label="Filter by text" oninput={event => choose({ q: event.currentTarget.value })} /></label>
    <label>from <input type="date" value={at.since} aria-label="From this day" onchange={event => choose({ since: event.currentTarget.value })} /></label>
    <label>to <input type="date" value={at.until} aria-label="Up to this day" onchange={event => choose({ until: event.currentTarget.value })} /></label>
    <div class="log-states" role="group" aria-label="Show">
        {#each SHOWS as [key, label]}
            <button type="button" aria-pressed={at.show === key} onclick={() => choose({ show: key })}>{label}</button>
        {/each}
    </div>
    <button type="button" onclick={() => choose({ q: "", since: "", until: "" })}>Clear</button>
</div>

{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if !found}
    {#if !trouble}<p class="side-note" role="status">Reading Records…</p>{/if}
{:else}
    <div class="records" style:--graph="{width}px">
        <h1 class="sr-only">Records of {found.name}</h1>
        {#if found.streams.length}
            {const head = $derived(found.records.find(row => row.labels.some(label => label.kind === "head")))}
            <p class="records-go">Go to
                {#if head}<a class="record-label" data-kind="head" href={record(head.id)}>HEAD</a>{/if}
                {#each found.streams as stream (stream.name)}<a class="record-label" data-kind="stream" href={record(stream.record)}>{stream.name}</a>{/each}
            </p>
        {/if}
        <ul class="record-rows">
            {#each found.uncommitted as work (work.task.id)}
                {#each [work.files ? "Uncommitted · " + work.files + " file" + (work.files === 1 ? "" : "s") : "", work.unassigned ? "Not assigned to this Task yet (" + work.unassigned + ")" : ""].filter(Boolean) as words (words)}
                    <li class="record-row record-open">
                        <span class="record-time"></span><span class="record-graph"></span>
                        <span class="record-head"><span class="record-subject">{words}</span></span>
                        <span class="record-task"><a class="change-id" data-series style:--series-hue={series(work.task.id).hue} style:--series-lightness="{series(work.task.id).lightness}%" title={work.task.title ?? "Not readable"} href="#task={at.repo}/{work.task.id}">{work.task.short}</a></span>
                    </li>
                {/each}
            {/each}
            {#each found.records as row, index (row.id)}
                {const lane = $derived(graph[index])}
                {const head = $derived(heading(found!.records, index))}
                {const here = $derived(row.labels.some(label => label.kind === "head"))}
                {#if head}<li class="record-day">{head}</li>{/if}
                <li class="record-row" data-head={here || undefined} data-unassigned={row.unassigned || undefined} title={row.unassigned ? "Not assigned to this Task yet" : undefined}>
                    <span class="record-time" title={when(row.time)}>{clock(row.time)}</span>
                    <svg class="record-graph" width={width} height={ROW} aria-hidden="true">
                        {#each lane.lines as line}<path d={path(line)} />{/each}
                        <circle cx={x(lane.col)} cy={ROW / 2} r="3.5" />
                    </svg>
                    <span class="record-head">
                        <button type="button" class="chevron" aria-expanded={opened === row.id} aria-label="Preview {row.id.slice(0, 7)}" onclick={() => { opened = opened === row.id ? "" : row.id; }}>{opened === row.id ? "⌄" : "›"}</button>
                        <a class="record-id" href={record(row.id)}><code>{row.id.slice(0, 7)}</code></a>
                        {#each row.labels as label (label.kind + label.name)}<span class="record-label" data-kind={label.kind} title={label.kind}>{label.name}</span>{/each}
                        <a class="record-subject" href={record(row.id)} title={row.subject}>{row.subject}</a>
                        <Copy value={row.id} label="Copy the Record ID" />
                    </span>
                    <span class="record-task">
                        {#if row.unassigned}<span class="sr-only">Not assigned to this Task yet</span>{/if}
                        {#if row.task}<a class="change-id" data-series style:--series-hue={series(row.task.id).hue} style:--series-lightness="{series(row.task.id).lightness}%" title={row.task.title ?? "Not readable"} href="#task={at.repo}/{row.task.id}">{row.task.short}</a>{/if}
                    </span>
                    <span class="record-author">{#if row.tool}<span class="side-author claim-tool" data-tool={row.tool} title={TOOLS[row.tool]}></span>{/if}{row.author}</span>
                </li>
                {#if opened === row.id}
                    <li class="record-preview">
                        <Commit source="/api/v1/records/{at.repo}/{row.id}" {version} split={!!at.split} layout={split => choose({ split })} />
                    </li>
                {/if}
            {:else}
                <li class="side-note">{filtered ? "No Record matches the filter." : "No Records."}</li>
            {/each}
        </ul>
        {#if found.records.length < found.total}
            <button type="button" onclick={() => { limit += STEP; }}>Older Records ({found.total - found.records.length})</button>
        {:else if found.total}
            <p class="side-note">{found.cut ? "The history is longer than is read." : filtered ? "" : "Beginning of history."}</p>
        {/if}
    </div>
{/if}
