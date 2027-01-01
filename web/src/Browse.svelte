<!-- The files of one Record: the list on the left, the chosen file beside it. -->
<script lang="ts">
    import Copy from "./Copy.svelte";
    import type { WebTree } from "./api.gen.ts";
    import FileView from "./FileView.svelte";
    import { files, formatFiles, type FilesRoute } from "./route.ts";
    import { above, tree, type Folder } from "./tree.ts";

    let { at, version }: { at: FilesRoute; version: number } = $props();

    let found = $state.raw<WebTree | null>(null);
    let trouble = $state("");
    let retry = $state(0);
    // What was opened or closed by hand; the folders above the chosen file are open.
    let chosen = $state<Record<string, boolean>>({});
    const source = $derived("/api/v1/files/" + at.repo + (at.record ? "?at=" + at.record : ""));

    $effect(() => {
        const from = source, _ = version, __ = retry;
        let stale = false;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Record is not here." : "Could not read the file list.");
            const next: WebTree = await answer.json();
            if (!stale) { found = next; trouble = ""; }
        }).catch(error => { if (!stale) trouble = error.message; });
        return () => { stale = true; };
    });

    const top = $derived(found ? tree(found.entries) : null);
    const inside = $derived(new Set(at.path ? above(at.path) : []));
    const open = (path: string) => chosen[path] ?? inside.has(path);
    const head = $derived(found ? files(at.repo) : null);
    const stand = $derived(at.record ? at.record.slice(0, 8) : "HEAD");
    const to = (path: string) => formatFiles({ ...at, path, view: null, line: null });
    // The chosen file comes into view in the list when the list or the file is new.
    let shown = "";
    const reveal = (node: HTMLElement) => {
        const key = at.path + " " + at.record;
        if (shown !== key) { shown = key; node.scrollIntoView({ block: "nearest" }); }
    };
</script>

{#snippet folder(one: Folder)}
    <ul>
        {#each one.folders as sub (sub.path)}
            <li>
                <button type="button" class="tree-folder" aria-expanded={open(sub.path)} onclick={() => { chosen[sub.path] = !open(sub.path); }}>{open(sub.path) ? "▾ " : "▸ "}{sub.name}</button>
                {#if open(sub.path)}{@render folder(sub)}{/if}
            </li>
        {/each}
        {#each one.files as file (file.path)}
            <li>
                {#if file.odd}
                    <span class="tree-file tree-submodule" title="The name holds a control character; the file cannot be opened here.">{file.name}<span class="tree-secret">not opened</span></span>
                {:else if file.submodule}
                    <span class="tree-file tree-submodule">{file.name} <Copy value={file.submodule} label="Copy the Record ID"><code title="Submodule at {file.submodule}">{file.submodule.slice(0, 8)}</code></Copy></span>
                {:else if at.path === file.path}
                    <a class="tree-file" aria-current="true" href={to(file.path)} {@attach reveal}>{file.name}{#if file.secret}<span class="tree-secret">secret</span>{/if}</a>
                {:else}
                    <a class="tree-file" href={to(file.path)}>{file.name}{#if file.secret}<span class="tree-secret">secret</span>{/if}</a>
                {/if}
            </li>
        {/each}
    </ul>
{/snippet}

{#if trouble}<p class="side-note wait-warning" role="status">{trouble} <button type="button" onclick={() => { retry++; }}>Retry</button></p>{/if}
{#if !found}
    {#if !trouble}<p class="side-note" role="status">Reading files…</p>{/if}
{:else}
    <div class="browse">
        <nav class="tree" aria-label="Files">
            <div class="tree-head">
                <h1>Files</h1>
                {#if found.streams.length}
                    <select aria-label="Files at" value={at.record ?? ""} onchange={event => { location.hash = formatFiles({ ...at, record: event.currentTarget.value || null }); }}>
                        <option value="">HEAD</option>
                        {#each found.streams as stream (stream.name)}<option value={stream.record}>{stream.name}</option>{/each}
                        {#if at.record && !found.streams.some(stream => stream.record === at.record)}<option value={at.record}>{stand}</option>{/if}
                    </select>
                {:else if at.record}<Copy value={at.record} label="Copy the Record ID"><code>{stand}</code></Copy>{:else}<code>{stand}</code>{/if}
            </div>
            {#if top && found.entries.length}{@render folder(top)}
            {:else}<p class="side-note">No tracked files are available at {stand}.</p>{/if}
            {#if found.cut}<p class="side-note wait-warning">More files than are listed.</p>{/if}
            {#if found.unnamed}<p class="side-note wait-warning">{found.unnamed} file{found.unnamed === 1 ? " whose name is" : "s whose names are"} not UTF-8 {found.unnamed === 1 ? "is" : "are"} not listed.</p>{/if}
        </nav>
        <div class="browse-file">
            {#if at.path && found.at}
                {#key at.path}<FileView {at} record={found.at} {version} />{/key}
            {:else}
                <p class="side-note">Choose a file to read its contents.</p>
            {/if}
        </div>
    </div>
{/if}
