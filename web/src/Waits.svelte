<!-- "Waits for you": pushes of local default branches. Nothing waits, no block. -->
<script lang="ts">
    import type { WebRepository } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import Fold from "./Fold.svelte";
    import { IDENTITY } from "./model.ts";

    let { repos }: { repos: WebRepository[] } = $props();
    const waiting = $derived(repos.filter(repo => repo.push !== null));
</script>

{#if waiting.length}
    <section class="waits">
        <Fold id="waits" title="Waits for you · {waiting.length}">
            {#each waiting as repo (repo.key)}
                {const push = $derived(repo.push!)}
                <div>
                    <div class="wait-line">
                        <b>{repo.name}</b>
                        <small>{push.count} unpushed Record{push.count === 1 ? "" : "s"}</small>
                        {#if push.command_copy !== null}<Copy value={push.command_copy} label="Copy command for {repo.name}" />{/if}
                    </div>
                    {#if push.command}
                        <details>
                            <summary title="Show the complete command">{push.action}</summary>
                            <code>{push.command}</code>
                            {#if push.command_copy === null}<span class="wait-warning">No copy: a name holds a control character.</span>{/if}
                        </details>
                    {:else}
                        <span class="wait-warning">{IDENTITY[push.identity] || "Check Git identity"}</span>
                    {/if}
                </div>
            {/each}
        </Fold>
    </section>
{/if}
