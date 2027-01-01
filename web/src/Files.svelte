<!-- The changed files of a Task, each diff closed until asked for, or of one commit, each open. As the present viewer. -->
<script lang="ts">
    import type { WebFiles } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import Diff from "./Diff.svelte";
    import { figure, mark, STATUS } from "./task.ts";

    let { files, source, split, layout, version, start = false, page }:
        {
            files: WebFiles; source: string; split: boolean; layout: (split: boolean) => void; version: number; start?: boolean;
            // Where a file is read as a whole; nothing for a file that has no such page.
            page?: (file: WebFiles["files"][number]) => string | null;
        } = $props();
    // What was clicked; the others stay as the list starts.
    let chosen = $state<Record<string, boolean>>({});
    const layouts = [["Unified", false], ["Side by side", true]] as const;
</script>

{#if !files.files.length}<p class="side-note">No net file changes.</p>{/if}
{#if files.total > files.files.length}<p class="side-note wait-warning">{files.files.length} of {files.total} files are listed.</p>{/if}
<!-- Two names can show alike, so the position is part of the key. -->
{#each files.files as file, index (index + "\0" + file.path)}
    {const open = $derived(chosen[file.path] ?? start)}
    <section class="file">
        <div class="file-bar">
            <!-- The whole row opens the file; its one button is the path. -->
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <div class="file-head" onclick={event => { if (!(event.target as Element).closest("button, a")) chosen[file.path] = !open; }}>
                <span class="file-status">{STATUS[file.status]}{file.similarity !== null && file.similarity < 100 ? " " + file.similarity + "%" : ""}</span>
                <span class="file-path">
                    {#if file.old_path}<Copy value={file.old_path} label="Copy the path {file.old_path}"><span class="file-name">{file.old_path}</span></Copy> → {/if}
                    <Copy value={file.path} label="Copy the path {file.path}"><button type="button" class="file-name" aria-expanded={open} onclick={() => { chosen[file.path] = !open; }}>{file.path}</button></Copy>
                </span>
                {#if mark(file)}<span class="change-unsaved">{mark(file)}</span>{/if}
                <span class="file-count">{figure(file)}</span>
            </div>
            {const whole = $derived(file.status === "deleted" || file.kind === "binary" || file.kind === "submodule" || file.path.includes("\ufffd") ? null : page?.(file))}
            {#if whole}
                <span class="file-views">
                    {#each [["File", ""], ["Annotate", "&view=annotate"], ["History", "&view=history"]] as const as [name, view]}
                        <a class="layout-button file-open" href={whole + view} aria-label="{name} {file.path}">{name}</a>
                    {/each}
                </span>
            {/if}
            {#if file.kind === "text"}
                <span class="diff-tools" role="group" aria-label="Diff layout for {file.path}">
                    {#each layouts as [label, side]}
                        <button type="button" class="layout-button" aria-pressed={split === side}
                            onclick={() => layout(side)}>{label}</button>
                    {/each}
                </span>
            {/if}
        </div>
        {#if open}<Diff source="{source}/diff/{index}" path={file.path} {version} {split} />{/if}
    </section>
{/each}
