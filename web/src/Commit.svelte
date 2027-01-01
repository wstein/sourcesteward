<!-- One commit of a Task, opened under its row: message, author, date, the full hash and its files. -->
<script lang="ts">
    import type { WebCommitPage } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import Files from "./Files.svelte";
    import { fileAt, formatFiles } from "./route.ts";
    import { stamp } from "./task.ts";

    let { repo, source, split, layout, version }:
        { repo: string; source: string; split: boolean; layout: (split: boolean) => void; version: number } = $props();

    let page = $state<WebCommitPage | null>(null);
    let trouble = $state("");

    $effect(() => {
        const from = source, _ = version;
        let stale = false;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Record is not here." : "Could not read the Record.");
            const found: WebCommitPage = await answer.json();
            if (!stale) { page = found; trouble = ""; }
        }).catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });
</script>

<div class="commit-open">
    {#if trouble}<p class="side-note wait-warning">{trouble}</p>{/if}
    {#if !page}
        {#if !trouble}<p class="side-note">Reading Record…</p>{/if}
    {:else}
        <p class="commit-facts">
            <Copy value={page.record.id} label="Copy Record ID"><code>{page.record.id}</code></Copy>
            <span>{page.record.author} · {stamp(page.record.time)}</span>
            {#if page.parents.length}<span>parent {#each page.parents as id (id)}<Copy value={id} label="Copy the Record ID"><code>{id.slice(0, 8)}</code></Copy>{" "}{/each}</span>{/if}
        </p>
        <pre class="commit-message">{page.message}</pre>
        {#if page.message_cut}<p class="side-note">Message shortened.</p>{/if}
        {#if page.files}
            <Files files={page.files} {source} {version} start {split} {layout}
                page={file => formatFiles(fileAt(repo, page!.record.id, file.path))} />
        {:else}
            <p class="side-note">The files of this Record are not read.</p>
        {/if}
    {/if}
</div>
