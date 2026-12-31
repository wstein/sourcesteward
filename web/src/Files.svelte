<!-- The changed files of a Task, each diff closed until asked for, or of one commit, each open. As the present viewer. -->
<script lang="ts">
    import type { WebFiles } from "./api.gen.ts";
    import Diff from "./Diff.svelte";
    import { figure, mark, STATUS } from "./task.ts";

    let { files, source, version, start = false }: { files: WebFiles; source: string; version: number; start?: boolean } = $props();
    // What was clicked; the others stay as the list starts.
    let chosen = $state<Record<string, boolean>>({});
</script>

{#if !files.files.length}<p class="side-note">No file differs.</p>{/if}
{#if files.total > files.files.length}<p class="side-note wait-warning">{files.files.length} of {files.total} files are listed.</p>{/if}
<!-- Two names can show alike, so the position is part of the key. -->
{#each files.files as file, index (index + "\0" + file.path)}
    {const open = $derived(chosen[file.path] ?? start)}
    <section class="file">
        <button type="button" class="file-head" aria-expanded={open} onclick={() => { chosen[file.path] = !open; }}>
            <span aria-hidden="true">{open ? "▾" : "▸"}</span>
            <span class="file-status">{STATUS[file.status]}{file.similarity !== null && file.similarity < 100 ? " " + file.similarity + "%" : ""}</span>
            <span class="file-path">{file.old_path ? file.old_path + " → " + file.path : file.path}</span>
            {#if mark(file)}<span class="change-unsaved">{mark(file)}</span>{/if}
            <span class="file-count">{figure(file)}</span>
        </button>
        {#if open}<Diff source="{source}/diff/{index}" path={file.path} {version} />{/if}
    </section>
{/each}
