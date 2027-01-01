<!-- One file's diff, unified or side by side, asked for when it comes near the window. Its lines are file content:
text only. -->
<script lang="ts">
    import Copy from "./Copy.svelte";
    import type { WebDiff } from "./api.gen.ts";
    import { NOTICE, pairs, portion, unified, type Row } from "./task.ts";

    let { source, path, version, split }: { source: string; path: string; version: number; split: boolean } = $props();

    let near = $state(false);
    let diff = $state<WebDiff | null>(null);
    let trouble = $state("");
    let shown = $state(portion(0, Infinity));
    let reading = 0;
    const found = $derived(pairs(diff?.lines.slice(0, shown) ?? []));
    const sides = [["left", "Before"], ["right", "After"]] as const;

    function watch(node: HTMLElement) {
        const observer = new IntersectionObserver(entries => {
            if (entries.some(entry => entry.isIntersecting)) near = true;
        }, { rootMargin: "200px" });
        observer.observe(node);
        return () => observer.disconnect();
    }

    // Again after each change that the server tells of; what stands stays until the new answer.
    $effect(() => {
        const from = source, wanted = path, _ = version;
        if (!near) return;
        const mine = ++reading;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(String(answer.status));
            const next: WebDiff = await answer.json();
            if (mine !== reading) return;
            // The list has changed under the position asked for; the next read of the list mends it.
            diff = next.path === wanted ? next : null;
            trouble = next.path === wanted ? "" : "The list of files changed; reading it again.";
        }).catch(error => { if (mine === reading) trouble = "Could not read the diff (" + error.message + ")."; });
    });
</script>

{#snippet code(row: Row, state: string)}
    <span class="code {state}">{#if row.words?.word}{row.words.head}<span class="word">{row.words.word}</span>{row.words.tail}{:else}{row.text}{/if}</span>
{/snippet}

<div class="diff-box" {@attach watch}>
    {#if trouble}<p class="side-note wait-warning">{trouble}</p>{/if}
    {#if !diff}
        {#if !trouble}<p class="side-note">Reading diff…</p>{/if}
    {:else if diff.kind === "submodule"}
        <div class="gitlink">
            <p>Submodule:
                {#if diff.old_record}<Copy value={diff.old_record} label="Copy the Record ID"><code>{diff.old_record}</code></Copy>{:else}<code>none</code>{/if} to
                {#if diff.new_record}<Copy value={diff.new_record} label="Copy the Record ID"><code>{diff.new_record}</code></Copy>{:else}<code>none or not committed</code>{/if}</p>
            {#if diff.records?.length}
                <h4>Records in old..new</h4>
                <ul>{#each diff.records as commit (commit.id)}<li><Copy value={commit.id} label="Copy the Record ID"><code>{commit.id.slice(0, 8)}</code></Copy> {commit.subject}</li>{/each}</ul>
                {#if diff.more}<p>Showing the first {diff.records.length} Records.</p>{/if}
            {:else}
                <p class="side-note">{diff.records ? "No Record between them." : "The Records between them are not read."}</p>
            {/if}
        </div>
    {:else if NOTICE[diff.kind]}
        <p class="side-note">{NOTICE[diff.kind]}</p>
    {:else}
        {#if !diff.lines.length}<p class="side-note">No lines differ.</p>{/if}
        {#if split}
            <div class="diff-split" style:--diff-rows={found.length}>
                {#each sides as [side, title]}
                    <div class="diff-side" role="region" aria-label="{title} · Diff for {path}">
                        {#each found as pair}
                            {const row = $derived(pair.single ?? pair[side] ?? null)}
                            {#if pair.single?.kind === "hunk" || pair.single?.kind === "note"}
                                <div class="ds {pair.single.kind}"><span class="code">{pair.single.text}</span></div>
                            {:else}
                                {const state = $derived(pair.single ? "" : row ? row.kind : "gap")}
                                {#if row?.kind === "note"}
                                    <div class="ds note"><span class="code">{row.text}</span></div>
                                {:else}
                                <div class="ds">
                                    <span class="ln {state}">{(side === "left" ? row?.old : row?.new) ?? ""}</span>
                                    <span class="sign {state}">{state === "removed" ? "-" : state === "added" ? "+" : ""}</span>
                                    {#if row}{@render code(row, state)}{:else}<span class="code gap"></span>{/if}
                                </div>
                                {/if}
                            {/if}
                        {/each}
                    </div>
                {/each}
            </div>
        {:else}
            <div class="diff-lines" role="region" aria-label="Diff for {path}">
                {#each unified(found) as row}
                    <div class="dl {row.kind}">
                        {#if row.kind === "hunk" || row.kind === "note"}
                            <span class="code">{row.text}</span>
                        {:else}
                            <span class="ln">{row.old ?? ""}</span><span class="ln">{row.new ?? ""}</span>
                            <span class="sign">{row.kind === "added" ? "+" : row.kind === "removed" ? "-" : ""}</span>
                            {@render code(row, "")}
                        {/if}
                    </div>
                {/each}
            </div>
        {/if}
        {#if shown < diff.lines.length}
            <p class="diff-portion">
                <button type="button" onclick={() => { shown = portion(shown, diff!.lines.length); }}>
                    {portion(shown, diff.lines.length) === diff.lines.length ? "Show rest of diff" : "Show next part of diff"}
                </button>
                <span>{shown} of {diff.lines.length} diff lines shown</span>
            </p>
        {/if}
        {#if diff.cut}<p class="side-note wait-warning">Server limit reached: lines are left out or shortened.</p>{/if}
    {/if}
</div>
