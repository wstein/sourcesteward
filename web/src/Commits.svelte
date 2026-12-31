<!-- A list of commits of a Task, one of them opened. -->
<script lang="ts">
    import type { WebCommit } from "./api.gen.ts";
    import Commit from "./Commit.svelte";
    import { number, TOOLS } from "./model.ts";
    import { address, format, type Route } from "./route.ts";
    import { when } from "./task.ts";

    let { commits, route, version }: { commits: WebCommit[]; route: Route; version: number } = $props();
</script>

<ul class="commits">
    {#each commits as commit (commit.id)}
        {const open = $derived(route.commit === commit.id)}
        <li>
            <a class="commit-row" aria-expanded={open} href={format({ ...route, commit: open ? null : commit.id })}>
                <span class="commit-time">{when(commit.time)}</span>
                <code>{commit.id.slice(0, 8)}</code>
                <span class="commit-subject">{commit.subject}</span>
                {#if commit.tool}<span class="side-author claim-tool" data-tool={commit.tool} title={TOOLS[commit.tool]}></span>{/if}
                <span class="commit-numbers" title="{commit.author}{commit.on_stream ? ', on the Stream' : ''}">
                    {commit.on_stream ? "on Stream · " : ""}{number(commit.files)} file{commit.files === 1 ? "" : "s"}
                    <span class="add">+{number(commit.added)}</span>/<span class="del">−{number(commit.removed)}</span>
                </span>
            </a>
            {#if open}<Commit source="{address(route)}/commits/{commit.id}" {version} />{/if}
        </li>
    {/each}
</ul>
