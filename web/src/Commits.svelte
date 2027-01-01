<!-- Commits of a Task by day, as the rows of the present viewer; one of them opened. -->
<script lang="ts">
    import Copy from "./Copy.svelte";
    import type { WebCommit } from "./api.gen.ts";
    import Commit from "./Commit.svelte";
    import { number, series, TOOLS } from "./model.ts";
    import { address, format, type Route } from "./route.ts";
    import Sheet from "./Sheet.svelte";
    import { clock, day, dayTitle, when } from "./task.ts";

    let { commits, route, version }: { commits: WebCommit[]; route: Route; version: number } = $props();
    const colour = $derived(series(route.task));
</script>

<ul class="commits" style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%">
    {#each commits as commit, index (commit.id)}
        {const open = $derived(route.commit === commit.id)}
        {#if !index || day(commit.time) !== day(commits[index - 1].time)}<li class="day">{dayTitle(day(commit.time))}</li>{/if}
        <li>
            <span class="commit-time" title={when(commit.time)}>{clock(commit.time)}</span>
            <div class="commit-main">
                <!-- The link lies under the row; the ID stands above it with its own sign. -->
                <div class="commit-row" aria-expanded={open}>
                    <a class="commit-cover" aria-label="{open ? "Close" : "Open"} {commit.subject}" aria-expanded={open} href={format({ ...route, commit: open ? null : commit.id })}></a>
                    <span class="chevron" aria-hidden="true">{open ? "⌄" : "›"}</span>
                    <Copy value={commit.id} label="Copy the Record ID"><a href={format({ ...route, commit: open ? null : commit.id })}><code>{commit.id.slice(0, 7)}</code></a></Copy>
                    <span class="commit-subject">{commit.subject}</span>
                    {#if commit.tool}<span class="side-author claim-tool" data-tool={commit.tool} title={TOOLS[commit.tool]}></span>{/if}
                    <span class="commit-numbers" title="Changed files and lines{commit.on_stream ? '; on the Stream' : ''}">
                        <span class="sheets"><Sheet />{number(commit.files)}</span>
                        <span><span class="add">+{number(commit.added)}</span>/<span class="del">−{number(commit.removed)}</span></span>
                    </span>
                    <span class="commit-author">{commit.author}</span>
                </div>
                {#if open}<Commit repo={route.repo} source="{address(route)}/records/{commit.id}" {version} split={!!route.split}
                    layout={split => { location.hash = format({ ...route, split }); }} />{/if}
            </div>
        </li>
    {/each}
</ul>
