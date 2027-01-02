<script lang="ts">
    import type { WebTaskItem, WebTaskItems } from "./api.gen.ts";
    import { formatBacklog } from "./backlog.ts";
    import WorkChip from "./WorkChip.svelte";
    import Copy from "./Copy.svelte";
    let { repo, task, version }: { repo: string; task: string; version: number } = $props();
    let items = $state<WebTaskItem[]>([]), trouble = $state("");
    let lastSource = "";
    $effect(() => {
        const source = "/api/v1/work-items/" + repo + "/tasks/" + task, _ = version;
        let stale = false;
        if (source !== lastSource) { items = []; lastSource = source; }
        trouble = "";
        fetch(source, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error("Work item links cannot be read.");
            const found: WebTaskItems = await answer.json();
            if (found.api !== "v1" || !Array.isArray(found.items) || found.items.some(item => typeof item.id !== "string"
                || (item.number !== null && (!Number.isSafeInteger(item.number) || item.number < 1))))
                throw new Error("Work item links are in another form; reload the page.");
            if (!stale) items = found.items;
        }).catch(error => { if (!stale) trouble = String(error.message); });
        return () => { stale = true; };
    });
</script>
{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if items.length}
    <div class="task-items"><span class="caption">Work items</span>
        {#each items as item (item.id)}
            <span class="linked-item">
                {#if item.number !== null}<WorkChip number={item.number} href={formatBacklog({ repo, number: item.number, q: "", state: "open" })} />
                {:else}<Copy value={item.id} label="Copy the work item ID"><code>{item.id.slice(0, 7)}</code></Copy>{/if}
                <span>{item.title ?? "Unknown work item"}</span>
                {#if item.changed}<span class="changed">Changed since this Task started</span>{/if}
            </span>
        {/each}
    </div>
{/if}
<style>
    .task-items { display: flex; flex-wrap: wrap; gap: .55rem 1rem; margin: 1rem 0; font-size: .85rem; }
    .caption { color: var(--muted); } .linked-item { display: inline-flex; gap: .5rem; align-items: baseline; flex-wrap: wrap; overflow-wrap: anywhere; }
    .changed { color: var(--notice); font-size: .75rem; }
</style>
