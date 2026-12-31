<!-- The two overlapping signs of a Task: who wrote it and who has it now. -->
<script lang="ts">
    import type { WebTask } from "./api.gen.ts";

    let { task, words }: { task: WebTask; words: string } = $props();
</script>

<span class="side-signs">
    <span class="side-face side-wrote" title={words}>
        <span class={["side-author", task.author && "claim-tool"]} data-tool={task.author} data-unknown={task.author ? undefined : "true"}>{task.author ? "" : "?"}</span>
    </span>
    {#if task.holder}
        <span class="side-face side-works" title={words}>
            <span class={["side-author", task.tool && "claim-tool"]} data-tool={task.tool} data-unknown={task.tool ? undefined : "true"}>{task.tool ? "" : "?"}</span>
        </span>
    {:else}
        <span class="side-face side-nobody" title={words}></span>
    {/if}
</span>
