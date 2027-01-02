<!-- The Records of a repository as a graph, by day, as the Commits page of the present viewer. -->
<script module lang="ts">
    // Where the list was left, so that Back from a Record returns there with the same rows.
    const kept = { query: "", limit: 0, y: 0, opened: "" };
</script>

<script lang="ts">
    import { tick, untrack } from "svelte";
    import type { Overview, WebRecords, WebRecordRow } from "./api.gen.ts";
    import Chip from "./Chip.svelte";
    import { fit, labelTitle } from "./labels.ts";
    import { limits } from "./layout.ts";
    import Commit from "./Commit.svelte";
    import Copy from "./Copy.svelte";
    import { counted, countWhenSeen } from "./counts.svelte.ts";
    import { beyond, COL, drawing, joined, lanes, lanesDrawn, type Lane } from "./graph.ts";
    import { number, series, TOOLS } from "./model.ts";
    import { formatRecords, type RecordsRoute } from "./route.ts";
    import Sheet from "./Sheet.svelte";
    import Subject from "./Subject.svelte";
    import { prefixed } from "./prefix.ts";
    import { scopes } from "./scopes.svelte.ts";
    import { clock, day, dayTitle, stamp } from "./task.ts";

    let { at, version, overview, onjumps }: { at: RecordsRoute; version: number; overview: Overview | null;
        onjumps: (jumps: { name: string; record: string }[]) => void } = $props();

    const STEP = 200;
    let found = $state.raw<WebRecords | null>(null);
    let trouble = $state("");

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

    // Only as the list appears: it returns to where it was left.
    let returning = untrack(() => kept.query === query);
    let limit = $state(returning ? Math.max(STEP, kept.limit) : STEP);
    let opened = $state(returning ? kept.opened : "");
    $effect(() => {
        const leave = () => { if (found) Object.assign(kept, { query, limit, y: scrollY, opened }); };
        addEventListener("scroll", leave, { passive: true });
        addEventListener("click", leave, { capture: true });
        return () => { removeEventListener("scroll", leave); removeEventListener("click", leave, { capture: true }); };
    });

    $effect(() => {
        const from = query, most = limit, _ = version;
        let stale = false;
        // The answer comes in pieces of at most 500 rows.
        (async () => {
            let all: WebRecords | null = null;
            let start = 0;
            do {
                const answer = await fetch(from + "&from=" + start + "&limit=" + Math.min(500, most - start), { cache: "no-store" });
                if (!answer.ok) throw new Error(answer.status === 404 ? "This repository is not here." : "Could not read the Records.");
                const part: WebRecords = await answer.json();
                if (stale) return;
                const listed: WebRecordRow[] = (all as WebRecords | null)?.records ?? [];
                all = { ...part, records: joined(listed, part.records) };
                start += part.records.length;
                if (!part.records.length) break;
            } while (start < Math.min(most, all.total));
            found = all;
            trouble = "";
            if (returning) {
                returning = false;
                await tick();
                scrollTo(0, kept.y);
            }
        })().catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });
    $effect(() => {
        const head = found?.records.find(row => row.labels.some(label => label.kind === "head"));
        onjumps([...(head ? [{ name: "HEAD", record: head.id }] : []), ...(found?.streams ?? [])]);
    });

    // Below 700 px a subject takes two lines, and the graph is as high as its row.
    const media = matchMedia("(max-width: 700px)");
    let narrow = $state(media.matches);
    $effect(() => {
        const change = () => { narrow = media.matches; };
        media.addEventListener("change", change);
        return () => media.removeEventListener("change", change);
    });

    // A filtered list leaves out the commits between its rows, so it draws no lines.
    const filtered = $derived(!!(at.q || at.since || at.until));
    const graph: Lane[] = $derived(!found ? [] : filtered ? found.records.map(() => ({ col: 0, lines: [], width: 1 })) : lanes(found.records, found.streams[0]?.record));
    // Further lanes lie on the last one drawn.
    const MOST = $derived(lanesDrawn(narrow));
    // Two lines as soon as the columns no longer fit beside each other; the same width as on the page of Tasks.
    let room = $state(0);
    // The same limits as on the Tasks page, so that the chip stands at one place.
    const two = $derived(room > 0 && room < 600);
    const touch = matchMedia("(hover: none)").matches;
    const crowded = $derived(overview ? limits(room, overview, touch) : null);
    const tight = $derived(!two && room > 0 && (room < 840 || !!crowded && (crowded.two || crowded.tight)));
    const ROW = $derived(two ? 46 : 28);
    const width = $derived(Math.min(MOST, Math.max(1, ...graph.map(lane => lane.width))) * COL + 6);
    const { x, path, arrow, shared } = $derived(drawing(ROW, MOST));
    const bundles = $derived(graph.some(lane => lane.lines.some(line => shared(lane, line))));
    /** The colour of a Task, for what belongs to it. */
    const hue = (task: { id: string } | null | undefined) => {
        const found = task && chip(task.id);
        return found ? "--series-hue:" + found.hue + ";--series-lightness:" + found.lightness + "%" : undefined;
    };
    const below = (lane: Lane) => lane.lines.filter(line => line.half === "bottom");
    const heading = (rows: WebRecordRow[], index: number) =>
        !index || day(rows[index].time) !== day(rows[index - 1].time) ? dayTitle(day(rows[index].time)) : "";

    const streams = $derived(found?.streams.map(stream => stream.name).join(", ") || "HEAD");
    const explained = $derived(at.show === "all" ? "Every Stream, branch, tag and Task, newest first."
        : streams + (at.show === "open" ? " and every open Task" : "") + ", newest first.");

    function split(value: boolean) {
        history.replaceState(null, "", formatRecords({ ...at, split: value }));
        dispatchEvent(new HashChangeEvent("hashchange"));
    }
    const record = (id: string) => formatRecords({ ...at, record: id });
    const chip = (id: string) => series(id);
</script>

{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if !found}
    {#if !trouble}<p class="side-note" role="status">Reading Records…</p>{/if}
{:else}
    <div class="records" data-scopes={scopes.full ? "" : undefined} style:--graph="{width}px" data-two={two || undefined} data-tight={tight || undefined} bind:clientWidth={room}>
        <h1 class="sr-only">Records of {found.name}</h1>
        <p class="records-explained">{explained} {beyond(found)}</p>
        {#if found.problem}<p class="side-note wait-warning" role="status">{found.problem}: their Records carry no Task or are missing.</p>{/if}
        <ul class="record-rows" {@attach prefixed(found.records.map(row => row.subject))}>
            {#each found.uncommitted as work (work.task.id)}
                {#each [work.files === null ? "Uncommitted files are not read" : work.files ? "Uncommitted · " + work.files + " file" + (work.files === 1 ? "" : "s") : "", work.unassigned ? "Not assigned to this Task yet (" + work.unassigned + ")" : ""].filter(Boolean) as words (words)}
                    <li class="record-row record-open">
                        <span class="record-time"></span><span class="record-graph"></span>
                        <span class="record-head"><span class="record-subject">{words}</span></span>
                        <span class="record-task"><Chip id={work.task.id} short={work.task.short} title={work.task.title ?? "Not readable"} href="#task={at.repo}/{work.task.id}" /></span>
                        {#if !two}<span class="record-files"></span><span class="record-lines"></span><span class="record-author"></span>{/if}
                    </li>
                {/each}
            {/each}
            {#each found.records as row, index (row.id)}
                {const lane = $derived(graph[index])}
                {const head = $derived(heading(found!.records, index))}
                {const here = $derived(row.labels.some(label => label.kind === "head"))}
                {const key = $derived(at.repo + "/" + row.id)}
                {const work = $derived(counted(key))}
                {#if head}
                    <li class="record-day">
                        <span></span>
                        <svg class="record-graph" {width} height="30" aria-hidden="true">
                            {#each lane.lines.filter(line => line.half === "top") as line}
                                {const task = $derived(found!.records[line.of].task)}
                                <path d="M{x(line.from)} 0V30" class={{ "record-more": shared(lane, line) }} data-series={task ? "" : undefined} style={hue(task)} />
                            {/each}
                        </svg>
                        <span class="record-date">{head}</span>
                    </li>
                {/if}
                <li class="record-row" id="record-{row.id}" data-head={here || undefined} data-series={row.task ? "" : undefined} style={hue(row.task)} title={row.unassigned ? "Not assigned to this Task yet" : undefined}
                    {@attach countWhenSeen({ key, source: "/api/v1/records/" + key + "/numbers" })}>
                    <span class="record-time" title={stamp(row.time)}>{clock(row.time)}</span>
                    <svg class="record-graph" {width} height={ROW} aria-hidden="true">
                        <!-- In a row made higher by its prefix the drawing of one row stands in the middle, unstretched, and
                             only the lines reach to its edges. -->
                        {#each lane.lines as line}
                            {const task = $derived(found!.records[line.of].task)}
                            {const top = $derived(line.half === "top")}
                            <svg y={top ? "0" : "50%"} width="100%" height="50%">
                                <line x1={x(top ? line.from : line.to)} x2={x(top ? line.from : line.to)} y1="0" y2="100%" transform="translate(0 {top ? -ROW / 2 : ROW / 2})" class={{ "record-more": shared(lane, line) }} data-series={task ? "" : undefined} style={hue(task)} />
                            </svg>
                        {/each}
                        <svg y="50%" overflow="visible"><g transform="translate(0 {-ROW / 2})">
                        {#each lane.lines as line}
                            {const task = $derived(found!.records[line.of].task)}
                            <path d={path(lane, line)} class={{ "record-more": shared(lane, line) }} data-series={task ? "" : undefined} style={hue(task)} />
                            <path class="record-arrow" d={arrow(lane, line)} data-series={task ? "" : undefined} style={hue(task)} />
                        {/each}
                        {#if row.on_stream}
                            <rect class="record-node" data-series={row.task ? "" : undefined} style={hue(row.task)} x={x(lane.col) - 4} y={ROW / 2 - 4} width="8" height="8" />
                        {:else if row.on_stream === null}
                            <path class="record-node" data-series={row.task ? "" : undefined} style={hue(row.task)} d="M{x(lane.col)} {ROW / 2 - 5}l5 5-5 5-5-5z" />
                        {:else}
                            <circle class="record-node" data-series={row.task ? "" : undefined} style={hue(row.task)} data-unassigned={row.unassigned || undefined} cx={x(lane.col)} cy={ROW / 2} r="4.5" />
                        {/if}
                        {#if row.tip || here}<circle class="record-dot" data-series={row.task ? "" : undefined} style={hue(row.task)} cx={x(lane.col)} cy={ROW / 2} r="1.8" />{/if}
                        </g></svg>
                    </svg>
                    {#snippet ident()}
                        <Copy value={row.id} label="Copy the Record ID"><a class="record-id" href={record(row.id)}><code>{row.id.slice(0, 7)}</code></a></Copy>
                    {/snippet}
                    {#snippet subject()}<a class="record-subject" href={record(row.id)} title={row.subject}><Subject title={row.subject} /></a>{/snippet}
                    {#snippet labels()}
                        <!-- The title gives way first, down to about these widths; then the labels are counted. -->
                        {const taken = $derived(two
                            ? room - (room > 480 ? 48 : 0) - width - 102 - Math.min(160, row.subject.length * 7.5)
                            : room - 40 - width - 70 - 54 - 77 - (tight ? 45 : 123) - 106 - Math.min(210, row.subject.length * 7.5))}
                        <!-- HEAD and the branch need about 100 px side by side; with less they are counted as well. -->
                        {const found = $derived(fit(row.labels, row.labels.length > 1 && taken < 100 ? -1 : taken))}
                        {#each found.shown as label (label.kind + label.name)}
                            {#if label.kind === "head"}<span class="record-label" data-kind={label.kind} title={labelTitle(label)}>{label.name}</span>
                            {:else}<Copy value={label.name} label="Copy the name {label.name}"><span class="record-label" data-kind={label.kind} title={labelTitle(label)}>{label.name}</span></Copy>{/if}
                        {/each}
                        {#if found.rest.length}
                            {const names = $derived(found.rest.map(label => label.name).join(", "))}
                            <span class="record-label record-rest" title={names}>+{found.rest.length}<span class="sr-only">: {names}</span></span>
                        {/if}
                    {/snippet}
                    {#snippet files()}<span class="record-files" title="Changed files"><Sheet />{number(work?.files)}</span>{/snippet}
                    {#snippet lines()}<span class="record-lines" title="Lines against the first parent">{#if work?.added === 0 && work.removed === 0}+0/−0{:else}<span class="add">+{number(work?.added)}</span>/<span class="del">−{number(work?.removed)}</span>{/if}</span>{/snippet}
                    <span class="record-head">
                        <button type="button" class="chevron" aria-expanded={opened === row.id} aria-label="Preview {row.id.slice(0, 7)}" onclick={() => { opened = opened === row.id ? "" : row.id; }}>{opened === row.id ? "⌄" : "›"}</button>
                        {#if two}
                            <span class="record-two">
                                <span class="record-first">{@render subject()}{@render labels()}</span>
                                <span class="record-second">{@render ident()}{@render files()}{@render lines()}</span>
                            </span>
                        {:else}
                            {@render ident()}{@render subject()}{@render labels()}
                        {/if}
                    </span>
                    <span class="record-task">
                        {#if row.unassigned}<span class="sr-only">Not assigned to this Task yet</span>{/if}
                        {#if row.task?.abandoned}<span class="record-abandoned" title="Abandoned Task" aria-label="Abandoned Task">✕</span>{/if}
                        {#if row.task}<Chip id={row.task.id} short={row.task.short} abandoned={row.task.abandoned} title={row.task.title ?? "Not readable"} href="#task={at.repo}/{row.task.id}" />{/if}
                    </span>
                    {#if !two}
                        {@render files()}{@render lines()}
                        <span class="record-author" title={row.author}>{#if row.tool}<span class="side-author claim-tool" data-tool={row.tool} title={TOOLS[row.tool]}></span>{/if}<span>{row.author}</span></span>
                    {/if}
                </li>
                {#if opened === row.id}
                    <li class="record-preview">
                        <span></span>
                        <svg class="record-graph" {width} aria-hidden="true">
                            {#each below(lane) as line}
                                {const task = $derived(found!.records[line.of].task)}
                                <line x1={x(line.to)} y1="0" x2={x(line.to)} y2="100%" class={{ "record-more": shared(lane, { ...line, from: line.to }) }} data-series={task ? "" : undefined} style={hue(task)} />
                            {/each}
                        </svg>
                        <Commit repo={at.repo} source="/api/v1/records/{at.repo}/{row.id}" {version} split={!!at.split} layout={split} />
                    </li>
                {/if}
            {:else}
                <li class="side-note">{filtered ? "No Record matches the filter." : "No Records."}</li>
            {/each}
        </ul>
        {#if found.records.length < found.total}
            <button type="button" onclick={() => { limit += STEP; }}>Older Records ({found.total - found.records.length})</button>
        {:else if beyond(found)}
            <p class="side-note">{beyond(found)}</p>
        {:else if found.total && !filtered}
            <p class="side-note">Beginning of history.</p>
        {/if}
        <ul class="record-legend" aria-label="Legend">
            <li><svg width="12" height="12" aria-hidden="true"><rect class="record-node" x="2" y="2" width="8" height="8" /></svg>On a Stream</li>
            <li><svg width="12" height="12" aria-hidden="true"><circle class="record-node" cx="6" cy="6" r="4.5" /></svg>Not on a Stream</li>
            {#if found.records.some(row => row.on_stream === null)}
                <li><svg width="12" height="12" aria-hidden="true"><path class="record-node" d="M6 1l5 5-5 5-5-5z" /></svg>Not known whether on a Stream</li>
            {/if}
            <li><svg width="12" height="12" aria-hidden="true"><circle class="record-node" cx="6" cy="6" r="4.5" /><circle class="record-dot" cx="6" cy="6" r="1.8" /></svg>Tip</li>
            {#if bundles}
                <li><svg width="12" height="12" aria-hidden="true"><path class="record-more" d="M6 0V12" /></svg>More lanes</li>
            {/if}
            <li><svg width="12" height="12" aria-hidden="true"><circle class="record-node" data-unassigned="true" cx="6" cy="6" r="4.5" /></svg>Not assigned to this Task yet</li>
            <li><span class="record-abandoned">✕</span>Abandoned Task</li>
        </ul>
    </div>
{/if}
