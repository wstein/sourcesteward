<!-- The lines of one file with the Record that brought each. -->
<script lang="ts">
    import type { WebAnnotation } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import { formatFiles, formatRecords, records, type FilesRoute } from "./route.ts";
    import { stamp } from "./task.ts";
    import { lines } from "./tree.ts";

    let { at, page }: { at: FilesRoute; page: WebAnnotation } = $props();

    const found = $derived(lines(page.body ?? ""));
    const blocks = $derived(page.unavailable ? [{ start: 0, len: found.length, record: "", author: "", time: 0, subject: "" }] : page.blocks);
    const to = (line: number) => formatFiles({ ...at, view: "annotate", line });
    const wanted = (node: HTMLElement) => { node.scrollIntoView({ block: "center" }); };
</script>

{#if page.unavailable}<p class="side-note wait-warning">The annotation is not available for this file.</p>{/if}
<div class="source blame" style:--digits="{String(found.length).length}ch">
    {#each blocks as block (block.start)}
        <div class="blame-block" data-plain={!block.record || undefined}>
            {#if block.record}
                <div class="blame-head" title={block.subject}>
                    <Copy value={block.record} label="Copy the Record ID"><a class="record-id" href={formatRecords({ ...records(at.repo), record: block.record })}><code>{block.record.slice(0, 7)}</code></a></Copy>
                    <span class="blame-author">{block.author}</span>
                    <span class="blame-time">{stamp(block.time).slice(0, 10)}</span>
                </div>
            {/if}
            <div class="blame-lines">
                {#each found.slice(block.start, block.start + block.len) as line, index}
                    {const number = $derived(block.start + index + 1)}
                    {#if at.line === number}
                        <div class="source-line" data-wanted="true" {@attach wanted}><a class="source-number" href={to(number)}>{number}</a><span class="source-code">{line}</span></div>
                    {:else}
                        <div class="source-line"><a class="source-number" href={to(number)}>{number}</a><span class="source-code">{line}</span></div>
                    {/if}
                {/each}
            </div>
        </div>
    {/each}
</div>
