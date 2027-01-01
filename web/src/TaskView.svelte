<!-- One Task beside the overview, laid out as the opened Change of the present viewer. -->
<script lang="ts">
    import Chip from "./Chip.svelte";
    import type { WebTaskPage } from "./api.gen.ts";
    import Commit from "./Commit.svelte";
    import Commits from "./Commits.svelte";
    import Copy from "./Copy.svelte";
    import Files from "./Files.svelte";
    import Markdown from "./Markdown.svelte";
    import { number, numbers, partial, people, series, SHOWN } from "./model.ts";
    import { address, fileAt, format, formatFiles, type Route, type Tab, formatRecords, records as graph } from "./route.ts";
    import Sheet from "./Sheet.svelte";
    import Signs from "./Signs.svelte";
    import { ago, note, usable, when } from "./task.ts";

    let { route, version }: { route: Route; version: number } = $props();

    let page = $state<WebTaskPage | null>(null);
    let trouble = $state("");
    let uncommitted = $state(false);
    let now = $state(Date.now());
    const source = $derived(address(route));

    $effect(() => {
        const from = source, _ = version;
        let stale = false;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Task is not here." : "stw serve could not read this Task.");
            const found: unknown = await answer.json();
            if (!usable(found, route.task)) throw new Error("stw serve answered in another form; reload the page.");
            if (!stale) { page = found; trouble = ""; now = Date.now(); }
        }).catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });
    $effect(() => {
        const timer = setInterval(() => { now = Date.now(); }, 30000);
        return () => clearInterval(timer);
    });

    // Another Task begins at its top, however far down the list beside it was left.
    const shown = $derived(route.repo + "/" + route.task);
    $effect(() => { if (shown) scrollTo(0, 0); });
    const task = $derived(page?.task);
    const badge = $derived(task ? SHOWN[task.state] : null);
    const word = $derived(badge?.label ?? (task?.state === "landed" ? "Landed"
        : task?.state === "finished-on-stream" ? "Finished, on Stream " + task.stream + (task.copied ? " as copies" : "") : "Abandoned"));
    const colour = $derived(series(route.task));
    const unsaved = $derived(page?.files?.files.filter(file => file.unsaved) ?? []);
    const TABS: Tab[] = ["records", "files"];
    const planned = $derived(task?.state === "planned");
    const records = $derived(task?.records ?? (planned ? 0 : null));
    // One short time for the line; the others stand in its tooltip.
    const time = $derived(task && task.since !== null ? ["In this state for", task.since] as const
        : task && task.claimed_at !== null ? ["Claimed", task.claimed_at] as const
            : task && task.created_at !== null ? ["Created", task.created_at] as const : null);
    const times = $derived(task ? "Created " + when(task.created_at) + "\nClaimed " + when(task.claimed_at)
        + "\nIn this state since " + when(task.since) : "");

    // What a tab holds beyond its number: "?" where the checkout does not tell.
    function more(tab: Tab): number | string {
        if (!page!.checkout) return 0;
        if (tab === "records") return task!.work && task!.work.unassigned === null ? "?" : page!.unassigned?.length ?? 0;
        return task!.work && task!.work.unsaved === null ? "?" : task!.work?.unsaved ?? 0;
    }
    // Where the Task's own Records cannot be told from others, only what is not committed is listed.
    const apart = $derived(!!page?.checkout && task?.work?.unassigned === null && task.work.files === null);

    function keys(event: KeyboardEvent) {
        const at = TABS.indexOf(route.tab);
        const next = event.key === "Home" ? 0 : event.key === "End" ? TABS.length - 1
            : event.key === "ArrowRight" || event.key === "ArrowLeft" ? (at + 1) % TABS.length : -1;
        if (next < 0) return;
        event.preventDefault();
        location.hash = format({ ...route, tab: TABS[next], commit: null });
        document.getElementById("tab-" + TABS[next])?.focus();
    }
</script>

{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if !page || !task}
    {#if !trouble}<p class="side-note" role="status">Reading Task…</p>{/if}
{:else}
    <header class="task-head" style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%">
        <h1><Chip id={task.id} short={task.short} title={task.id} /><span>{task.title ?? "Not readable"}</span></h1>
        <p class="task-facts">
            <span class="change-review-badge" data-status-tone={badge?.tone ?? "neutral"} title={badge?.hint ?? word}>{word}</span>
            {#if task.work}
                {const said = $derived(numbers(task))}
                <span class="task-count" title={said.join(", ")}>
                    <span class="sheets"><Sheet />{number(task.work.files)}{#if task.work.unsaved}<span class="change-unsaved">+{task.work.unsaved}</span>{/if}</span>
                    <span><span class="add">+{number(task.work.added)}</span>/<span class="del">−{number(task.work.removed)}</span>{partial(task.work) ? "+?" : ""}</span>
                </span>
            {/if}
            {#if time}<span title={times}>{time[0]} {ago(time[1], now)}{time[0] === "In this state for" ? "" : " ago"}</span>{/if}
            <span class="side-person" title={people(task)}><Signs {task} words={people(task)} /><span>{task.holder ?? task.finished_by ?? "nobody"}</span></span>
        </p>
        <p class="task-place">
            <a href={formatRecords({ ...graph(route.repo), show: "all", q: task.id })}>Open in Records</a> · Stream {#if task.stream}<Copy value={task.stream} label="Copy the name {task.stream}"><code>{task.stream}</code></Copy>{:else}<code>unknown</code>{/if} · Base
            {#if page.base}
                <Copy value={page.base.id} label="Copy the Record ID"><a href={format({ ...route, tab: "records", commit: page.base.id })}><code>{page.base.id.slice(0, 7)}</code></a></Copy> {page.base.subject}
            {:else}{planned ? "none yet" : "unknown"}{/if}
            {#if page.predecessor}
                · Follows <Copy value={page.predecessor} label="Copy the Task ID"><a href={format({ ...route, task: page.predecessor, tab: "records", commit: null })}><code>{page.predecessor.slice(0, 4)}</code></a></Copy>
            {/if}
        </p>
        {#if page.checkout}
            <p class="task-place">Worktree
                {#if page.checkout_copy !== null}<Copy value={page.checkout_copy} label="Copy path {page.checkout}"><code>{page.checkout}</code></Copy>
                {:else}<code>{page.checkout}</code> <span class="wait-warning">No copy: the name holds a control character.</span>{/if}</p>
        {/if}
        {#if page.sync || page.branches.length}
            <p class="change-sync">
                {#if page.sync}
                    {#if page.sync.pushed !== null}<span class="push-badge" data-pushed={page.sync.pushed}>{page.sync.pushed ? "Pushed" : "Unpushed"}</span>{/if}
                    {#if page.sync.records_apart}<span>Not all Records on Stream {task.stream}; the checkout is {page.sync.ahead} ahead, {page.sync.behind} behind</span>
                    {:else}<span>{page.sync.ahead} ahead, {page.sync.behind} behind Stream {task.stream}</span>{/if}
                {/if}
                {#if page.branches.length}<span>Git branches</span>{/if}
                {#each page.branches as name (name)}<Copy value={name} label="Copy the name {name}"><span class="branch-chip">{name}</span></Copy>{/each}
            </p>
        {/if}
        {#if page.release}
            <p class="change-sync">{!page.release.known ? "Release unknown" : page.release.tag === null ? "Not released yet" : "Release " + page.release.tag}</p>
        {/if}
        {#if note(page)}<p class="task-note">{note(page)}</p>{/if}
        {#if page.description}<Markdown text={page.description} />{/if}
    </header>
    <div class="tabs" role="tablist" aria-label="Task details">
        {#each TABS as tab}
            {const count = $derived(tab === "records" ? records : task!.work?.files
                ?? (planned ? 0 : task!.state === "landed" ? page!.files?.total ?? null : null))}
            {const extra = $derived(more(tab))}
            <button type="button" id="tab-{tab}" role="tab" aria-selected={route.tab === tab} aria-controls="task-tab"
                tabindex={route.tab === tab ? 0 : -1} onkeydown={keys}
                onclick={() => { location.hash = format({ ...route, tab, commit: null }); }}>
                {tab === "records" ? "Records" : "Files changed"} · {count ?? "?"}{#if extra}{" "}<span class="change-unsaved">+{extra}</span>{/if}
            </button>
        {/each}
    </div>
    <div id="task-tab" role="tabpanel" aria-labelledby="tab-{route.tab}" tabindex="0">
        {#if route.tab === "records"}
            {#if unsaved.length}
                <div class="uncommitted">
                    <button type="button" class="uncommitted-head" aria-expanded={uncommitted} onclick={() => { uncommitted = !uncommitted; }}>
                        Uncommitted · {unsaved.length} file{unsaved.length === 1 ? "" : "s"}
                    </button>
                    {#if uncommitted}
                        <ul class="uncommitted-list">
                            {#each unsaved as file}
                                <li><span class="file-status">{file.untracked ? "Untracked" : file.status}</span> {file.path}</li>
                            {/each}
                        </ul>
                    {/if}
                </div>
            {/if}
            {#if page.unassigned?.length}
                <div class="not-saved">
                    <h2>Not assigned ({page.unassigned.length}{page.unassigned.length === 50 ? "+" : ""})</h2>
                    <Commits commits={page.unassigned} {route} {version} />
                    <p class="side-note">Not assigned to this Task yet.</p>
                </div>
            {/if}
            {#if page.base}
                <p class="base-line">Base <Copy value={page.base.id} label="Copy the Record ID"><a href={format({ ...route, commit: route.commit === page.base.id ? null : page.base.id })}><code>{page.base.id.slice(0, 7)}</code></a></Copy></p>
                {#if route.commit === page.base.id}<Commit repo={route.repo} source="{source}/records/{route.commit}" {version} split={!!route.split}
                    layout={split => { location.hash = format({ ...route, split }); }} />{/if}
            {/if}
            {#if page.records}
                <h2>Records ({records ?? "?"})</h2>
                {#if page.records.length}
                    <Commits commits={page.records} {route} {version} />
                    {#if records !== null && records > page.records.length}<p class="side-note">The youngest {page.records.length} are listed.</p>{/if}
                {:else}
                    <p class="side-note">No Record yet.</p>
                {/if}
            {:else}
                <p class="side-note">{planned ? "No Record yet." : "The Records are unknown."}</p>
            {/if}
        {:else if page.files}
            <h2>{apart ? "Uncommitted files" : page.checkout ? "Files from base to worktree" : "Files in the Records"} ({page.files.total})</h2>
            {#if apart}<p class="side-note">Which Records are this Task's own cannot be told: only uncommitted files are listed.</p>{/if}
            <Files files={page.files} {source} {version} split={!!route.split} layout={split => { location.hash = format({ ...route, split }); }}
                page={file => task?.record && !file.unsaved && !file.untracked ? formatFiles(fileAt(route.repo, task.record, file.path)) : null} />
        {:else}
            <p class="side-note">{planned ? "No file is changed yet." : "The changed files are not known."}</p>
        {/if}
    </div>
{/if}
