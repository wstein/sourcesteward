<!-- The changed files of a Task or of one commit; each diff starts open. -->
<script lang="ts">
    import type { WebFiles } from "./api.gen.ts";
    import Diff from "./Diff.svelte";
    import { figure, mark, STATUS } from "./task.ts";

    let { files, source, version }: { files: WebFiles; source: string; version: number } = $props();
    let closed = $state<Record<string, boolean>>({});
</script>

{#if !files.files.length}<p class="side-note">No file differs.</p>{/if}
{#if files.total > files.files.length}<p class="side-note wait-warning">{files.files.length} of {files.total} files are listed.</p>{/if}
{#each files.files as file, index (file.path + "\0" + (file.old_path ?? ""))}
    <section class="file">
        <button type="button" class="file-head" aria-expanded={!closed[file.path]} onclick={() => { closed[file.path] = !closed[file.path]; }}>
            <span class="file-status">{STATUS[file.status]}{file.similarity !== null && file.similarity < 100 ? " " + file.similarity + "%" : ""}</span>
            <span class="file-path">{file.old_path ? file.old_path + " → " + file.path : file.path}</span>
            {#if mark(file)}<span class="change-unsaved">{mark(file)}</span>{/if}
            <span class="file-count">{figure(file)}</span>
        </button>
        {#if !closed[file.path]}<Diff source="{source}/diff/{index}" path={file.path} {version} />{/if}
    </section>
{/each}
