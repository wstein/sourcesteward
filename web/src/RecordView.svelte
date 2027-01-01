<!-- One Record: its message, parents and children, and the diff of each file. -->
<script lang="ts">
    import Chip from "./Chip.svelte";
    import type { WebRecordPage } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import Files from "./Files.svelte";
    import Markdown from "./Markdown.svelte";
    import { number } from "./model.ts";
    import { fileAt, files as browse, formatFiles, formatRecords, type RecordsRoute } from "./route.ts";
    import { stamp } from "./task.ts";

    let { at, version }: { at: RecordsRoute; version: number } = $props();

    let page = $state.raw<WebRecordPage | null>(null);
    let trouble = $state("");
    const source = $derived("/api/v1/records/" + at.repo + "/" + at.record);

    $effect(() => {
        const from = source, _ = version;
        let stale = false;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Record is not here." : "Could not read the Record.");
            const found: WebRecordPage = await answer.json();
            if (!stale) { page = found; trouble = ""; }
        }).catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });
    // Another Record begins at its top, however far down the list or the page it was opened from.
    const shown = $derived(at.repo + "/" + at.record);
    $effect(() => { if (shown) scrollTo(0, 0); });
    const body = $derived(page?.message.split("\n").slice(1).join("\n").trim() ?? "");
    const to = (id: string) => formatRecords({ ...at, record: id });
</script>

<p class="task-close record-back"><a href={formatRecords({ ...at, record: null })}>← Records</a></p>
{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if !page || page.record.id !== at.record}
    {#if !trouble}<p class="side-note" role="status">Reading Record…</p>{/if}
{:else}
    <header class="task-head record-page">
        <h1>{page.record.subject}</h1>
        <p class="task-facts">
            <span>{page.record.author} · {stamp(page.record.time)}</span>
            {#if page.committer}<span>committed by {page.committer}</span>{/if}
            <Copy value={page.record.id} label="Copy Record ID"><code>{page.record.id}</code></Copy>
        </p>
        {#if page.patch_id}<p class="task-place">Patch ID <Copy value={page.patch_id} label="Copy the patch ID"><code>{page.patch_id}</code></Copy></p>{/if}
        <p class="task-facts">
            {#each page.labels as label (label.kind + label.name)}
                {#if label.kind === "head"}<span class="record-label" data-kind={label.kind} title={label.kind}>{label.name}</span>
                {:else}<Copy value={label.name} label="Copy the name {label.name}"><span class="record-label" data-kind={label.kind} title={label.kind}>{label.name}</span></Copy>{/if}
            {/each}
            {#if page.unassigned}<span class="change-unsaved">Not assigned to this Task yet</span>{/if}
            {#if page.task}<Chip id={page.task.id} short={page.task.short} href="#task={at.repo}/{page.task.id}" title={page.task.title ?? "Not readable"} /> <span>{page.task.title ?? ""}</span>{/if}
            <a href={formatFiles(browse(at.repo, page.record.id))}>Browse files</a>
            <span>{number(page.record.files)} file{page.record.files === 1 ? "" : "s"} <span class="add">+{number(page.record.added)}</span>/<span class="del">−{number(page.record.removed)}</span></span>
        </p>
        {#each [["Parent", page.parents], ["Child", page.children]] as const as [name, ids]}
            {#if ids.length}
                <p class="task-place">{name}{ids.length === 1 ? "" : name === "Child" ? "ren" : "s"}
                    {#each ids as id (id)}<Copy value={id} label="Copy the Record ID"><a href={to(id)}><code>{id.slice(0, 8)}</code></a></Copy>{" "}{/each}</p>
            {/if}
        {/each}
        {#if body}<Markdown text={body} />{/if}
        {#if page.message_cut}<p class="side-note">Message shortened.</p>{/if}
    </header>
    {#if page.parents.length > 1}<p class="side-note">A merge: the files are compared with the first parent.</p>{/if}
    {#if page.files}
        <Files files={page.files} {source} {version} start split={!!at.split}
            page={file => formatFiles(fileAt(at.repo, at.record!, file.path))}
            layout={split => { location.hash = formatRecords({ ...at, split }); }} />
    {:else}
        <p class="side-note">The files of this Record are not read.</p>
    {/if}
{/if}
