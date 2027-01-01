<!-- The Records that changed one file, newest first, in the rows of Records. -->
<script lang="ts">
    import type { WebHistory } from "./api.gen.ts";
    import Chip from "./Chip.svelte";
    import Copy from "./Copy.svelte";
    import { series, TOOLS } from "./model.ts";
    import { fileAt, formatFiles, formatRecords, records, type FilesRoute } from "./route.ts";
    import Subject from "./Subject.svelte";
    import { prefixed } from "./prefix.ts";
    import { clock, day, dayTitle, stamp } from "./task.ts";

    let { at, page }: { at: FilesRoute; page: WebHistory } = $props();

    // The same limits as on the Records page.
    let room = $state(0);
    const two = $derived(room > 0 && room < 600);
    const tight = $derived(!two && room > 0 && room < 840);
    const hue = (task: { id: string } | null | undefined) => {
        const found = task && series(task.id);
        return found ? "--series-hue:" + found.hue + ";--series-lightness:" + found.lightness + "%" : undefined;
    };
    const heading = (index: number) => {
        const rows = page.entries;
        return !index || day(rows[index].time) !== day(rows[index - 1].time) ? dayTitle(day(rows[index].time)) : "";
    };
    const record = (id: string) => formatRecords({ ...records(at.repo), record: id });
</script>

<!-- Only a search that saw everything can say that no Record changed the file. -->
{#if !page.entries.length && !page.stopped && !page.unread}<p class="side-note">No Record changed this file.</p>{/if}
<div class="past" data-two={two || undefined} data-tight={tight || undefined} bind:clientWidth={room}>
    <ul class="record-rows" {@attach prefixed(page.entries.map(entry => entry.subject))}>
        {#each page.entries as entry, index (entry.record)}
            {const head = $derived(heading(index))}
            {#if head}
                <li class="record-day">
                    <span></span>
                    <span class="record-date">{head}</span>
                </li>
            {/if}
            {#snippet ident()}
                <Copy value={entry.record} label="Copy the Record ID"><a class="record-id" href={record(entry.record)}><code>{entry.record.slice(0, 7)}</code></a></Copy>
            {/snippet}
            {#snippet subject()}<a class="record-subject" href={record(entry.record)} title={entry.subject}><Subject title={entry.subject} /></a>{/snippet}
            {#snippet change()}
                <span class="past-change">{entry.change}{#if entry.from}<Copy value={entry.from} label="Copy the old path"><code class="past-from" title={entry.from}>{entry.from}</code></Copy>{/if}</span>
            {/snippet}
            {#snippet author()}
                <span class="record-author" title={entry.author}>{#if entry.tool}<span class="side-author claim-tool" data-tool={entry.tool} title={TOOLS[entry.tool]}></span>{/if}<span>{entry.author}</span></span>
            {/snippet}
            {#snippet task()}
                <span class="record-task">
                    {#if entry.task?.abandoned}<span class="record-abandoned" title="Abandoned Task" aria-label="Abandoned Task">✕</span>{/if}
                    {#if entry.task}<Chip id={entry.task.id} short={entry.task.short} abandoned={entry.task.abandoned} title={entry.task.title ?? "Not readable"} href="#task={at.repo}/{entry.task.id}" />{/if}
                </span>
            {/snippet}
            {#snippet file()}
                <span class="past-file">{#if entry.change !== "deleted"}<a class="layout-button file-open" href={formatFiles(fileAt(at.repo, entry.record, entry.path))} aria-label="File at {entry.record.slice(0, 7)}">File</a>{/if}</span>
            {/snippet}
            <li class="record-row" data-series={entry.task ? "" : undefined} style={hue(entry.task)}>
                <span class="record-time" title={stamp(entry.time)}>{clock(entry.time)}</span>
                <span class="record-head">
                    {#if two}
                        <span class="record-two">
                            <span class="record-first">{@render subject()}</span>
                            <span class="record-second">{@render ident()}{@render change()}{@render author()}</span>
                        </span>
                    {:else}
                        {@render ident()}{@render subject()}
                    {/if}
                </span>
                {#if two}
                    <!-- The Task above, the file below, so that the title keeps its width. -->
                    <span class="past-side">{@render task()}{@render file()}</span>
                {:else}
                    {@render change()}{@render task()}{@render author()}{@render file()}
                {/if}
            </li>
        {/each}
    </ul>
</div>
{#if page.more}<p class="side-note wait-warning">Only the newest {page.entries.length} Records are listed.</p>{/if}
{#if page.stopped}<p class="side-note wait-warning">The search ended early; older Records are not listed.</p>{/if}
{#if page.unread}<p class="side-note wait-warning">Records are missing here; the history may end early.</p>{/if}
