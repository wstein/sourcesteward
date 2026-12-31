<!-- One file's diff, unified, asked for when it comes near the window. Its lines are file content: text only. -->
<script lang="ts">
    import type { WebDiff } from "./api.gen.ts";
    import { NOTICE, portion } from "./task.ts";

    let { source, path, version }: { source: string; path: string; version: number } = $props();

    let near = $state(false);
    let diff = $state<WebDiff | null>(null);
    let trouble = $state("");
    let shown = $state(portion(0, Infinity));
    let reading = 0;

    function watch(node: HTMLElement) {
        const observer = new IntersectionObserver(found => {
            if (found.some(entry => entry.isIntersecting)) near = true;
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
            const found: WebDiff = await answer.json();
            if (mine !== reading) return;
            // The list has changed under the position asked for; the next read of the list mends it.
            diff = found.path === wanted ? found : null;
            trouble = found.path === wanted ? "" : "The list of files changed; reading it again.";
        }).catch(error => { if (mine === reading) trouble = "Could not read the diff (" + error.message + ")."; });
    });
</script>

<div class="diff" {@attach watch}>
    {#if trouble}<p class="side-note wait-warning">{trouble}</p>{/if}
    {#if !diff}
        {#if !trouble}<p class="side-note">Reading diff…</p>{/if}
    {:else if diff.kind === "submodule"}
        <p class="side-note">Submodule: <code>{diff.old_commit ?? "none"}</code> to <code>{diff.new_commit ?? "none or not committed"}</code></p>
    {:else if NOTICE[diff.kind]}
        <p class="side-note">{NOTICE[diff.kind]}</p>
    {:else}
        {#if !diff.lines.length}<p class="side-note">No lines differ.</p>{/if}
        <div class="diff-lines" role="table" aria-label="Diff for {path}">
            {#each diff.lines.slice(0, shown) as line}
                <div class="diff-line" data-kind={line.kind} role="row">
                    <span class="diff-no" role="cell">{line.old ?? ""}</span>
                    <span class="diff-no" role="cell">{line.new ?? ""}</span>
                    <span class="diff-sign" role="cell">{line.kind === "added" ? "+" : line.kind === "removed" ? "-" : ""}</span>
                    <span class="diff-text" role="cell">{line.text}</span>
                </div>
            {/each}
        </div>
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
