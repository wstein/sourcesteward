<!-- One Task beside the overview: head, Records and files. Every word of it comes from the server's answer. -->
<script lang="ts">
    import type { WebTaskPage } from "./api.gen.ts";
    import Commit from "./Commit.svelte";
    import Commits from "./Commits.svelte";
    import Copy from "./Copy.svelte";
    import Files from "./Files.svelte";
    import { number, numbers, people, SHOWN, partial } from "./model.ts";
    import { address, format, type Route, type Tab } from "./route.ts";
    import Signs from "./Signs.svelte";
    import { counted, note, usable, when } from "./task.ts";

    let { route, version }: { route: Route; version: number } = $props();

    let page = $state<WebTaskPage | null>(null);
    let trouble = $state("");
    let uncommitted = $state(false);
    const source = $derived(address(route));

    $effect(() => {
        const from = source, _ = version;
        let stale = false;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Task is not here." : "stw serve could not read this Task.");
            const found: unknown = await answer.json();
            if (!usable(found, route.task)) throw new Error("stw serve answered in another form; reload the page.");
            if (!stale) { page = found; trouble = ""; }
        }).catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });

    const task = $derived(page?.task);
    const badge = $derived(task ? SHOWN[task.state] : null);
    const word = $derived(badge?.label ?? (task?.state === "landed" ? "Landed" : "Abandoned"));
    const unsaved = $derived(page?.files?.files.filter(file => file.unsaved) ?? []);
    const TABS: Tab[] = ["records", "files"];
    const records = $derived(task?.records ?? (task?.state === "planned" ? 0 : null));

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
    <header class="task-head">
        <h1>{task.title ?? "Not readable"}</h1>
        <p class="task-facts">
            <span class="change-id" title={task.id}>{task.short}</span><Copy value={task.id} label="Copy Task ID" />
            <span class="change-review-badge" data-status-tone={badge?.tone ?? "neutral"} title={word}>{word}</span>
            <span class="side-person" title={people(task)}><Signs {task} words={people(task)} /><span>{task.holder ?? "nobody"}</span></span>
        </p>
        {#if task.work}
            {const said = $derived(numbers(task))}
            <p class="task-facts" title={said.join(", ")}>
                <span>{said[0]}</span><span>{said[1]}</span>
                <span><span class="add">+{number(task.work.added)}</span>/<span class="del">−{number(task.work.removed)}</span>{partial(task.work) ? "+?" : ""}</span>
            </p>
        {/if}
        <dl class="task-times">
            <dt>Stream</dt><dd>{task.stream ?? "unknown"}</dd>
            <dt>Base</dt>
            <dd>
                {#if page.base}
                    <a href={format({ ...route, tab: "records", commit: page.base.id })}><code>{page.base.id.slice(0, 8)}</code></a> {page.base.subject}
                {:else}{task.state === "planned" ? "none yet" : "unknown"}{/if}
            </dd>
            <dt>Created</dt><dd>{when(task.created_at)}</dd>
            {#if task.claimed_at !== null}<dt>Claimed</dt><dd>{when(task.claimed_at)}</dd>{/if}
            {#if task.since !== null}<dt>In this state since</dt><dd>{when(task.since)}</dd>{/if}
            {#if page.predecessor}
                <dt>Follows</dt><dd><a href={format({ ...route, task: page.predecessor, tab: "records", commit: null })}>{page.predecessor}</a></dd>
            {/if}
            {#if page.checkout}
                <dt>Worktree</dt><dd><code>{page.checkout}</code> <Copy value={page.checkout} label="Copy path {page.checkout}" /></dd>
            {/if}
        </dl>
        {#if note(page)}<p class="task-note">{note(page)}</p>{/if}
        {#if page.description}<pre class="task-description" aria-label="Description of the youngest Record">{page.description}</pre>{/if}
    </header>
    <div class="tabs" role="tablist" aria-label="Task details">
        {#each TABS as tab}
            <button type="button" id="tab-{tab}" role="tab" aria-selected={route.tab === tab} aria-controls="task-tab"
                tabindex={route.tab === tab ? 0 : -1} onkeydown={keys}
                onclick={() => { location.hash = format({ ...route, tab, commit: null }); }}>
                {tab === "records" ? counted("Records", records, page.unrecorded?.length ?? 0)
                    : counted("Files changed", task.work?.files ?? (task.state === "planned" ? 0 : null), task.work?.unsaved ?? 0)}
            </button>
        {/each}
    </div>
    <div id="task-tab" role="tabpanel" aria-labelledby="tab-{route.tab}" tabindex="0">
        {#if route.tab === "records"}
            {#if unsaved.length}
                <button type="button" class="fold" aria-expanded={uncommitted} onclick={() => { uncommitted = !uncommitted; }}>
                    {uncommitted ? "▾" : "▸"} Uncommitted · {unsaved.length} file{unsaved.length === 1 ? "" : "s"}
                </button>
                {#if uncommitted}
                    <ul class="uncommitted-list">
                        {#each unsaved as file}
                            <li><span class="file-status">{file.untracked ? "Untracked" : file.status}</span> <code>{file.path}</code></li>
                        {/each}
                    </ul>
                {/if}
            {/if}
            {#if page.unrecorded?.length}
                <h2>Not saved ({page.unrecorded.length}{page.unrecorded.length === 50 ? "+" : ""})</h2>
                <p class="side-note">Commits of the worktree that are no Record yet.</p>
                <Commits commits={page.unrecorded} {route} {version} />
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
                <p class="side-note">{task.state === "planned" ? "No Record yet." : "The Records are unknown."}</p>
            {/if}
            {#if route.commit && route.commit === page.base?.id}
                <h2>Base</h2>
                <Commit source="{source}/commits/{route.commit}" {version} />
            {/if}
        {:else if page.files}
            <h2>{page.checkout ? "Files from base to worktree" : "Files of the Records"} ({page.files.total})</h2>
            <Files files={page.files} {source} {version} />
        {:else}
            <p class="side-note">{task.state === "planned" ? "No file is changed yet." : "The changed files are not known."}</p>
        {/if}
    </div>
{/if}
