<!-- A description, drawn from the data of its Markdown: every piece is a text node. -->
<script lang="ts">
    import { markdown, type Span } from "./markdown.ts";

    // A `document` is a file: it may begin with front matter.
    let { text, document = false }: { text: string; document?: boolean } = $props();
    const blocks = $derived(markdown(text, document));
</script>

{#snippet spans(list: Span[])}
    {#each list as span}
        {#if span.t === "code"}<code>{span.s}</code>
        {:else if span.t === "strong"}<strong>{span.s}</strong>
        {:else if span.t === "em"}<em>{span.s}</em>
        {:else if span.t === "a"}<a href={span.href} target="_blank" rel="noopener noreferrer">{span.s}</a>{#if document && span.s !== span.href}{" "}<span class="link-target">({span.href})</span>{/if}
        {:else}{span.s}{/if}
    {/each}
{/snippet}

<div class="description">
    {#each blocks as block}
        {#if block.t === "h"}<svelte:element this={"h" + Math.min(6, block.level + 2)}>{@render spans(block.c)}</svelte:element>
        {:else if block.t === "p"}<p>{@render spans(block.c)}</p>
        {:else if block.t === "ul" || block.t === "ol"}
            <svelte:element this={block.t} start={block.start}>
                {#each block.items as item}<li style:margin-inline-start="{item.depth}rem">{@render spans(item.c)}</li>{/each}
            </svelte:element>
        {:else if block.t === "code"}<pre><code>{block.s}</code></pre>
        {:else if block.t === "quote"}<blockquote>{@render spans(block.c)}</blockquote>
        {:else if block.t === "hr"}<hr>
        {:else if block.t === "table"}
            <table>
                <thead><tr>{#each block.head as cell}<th>{@render spans(cell)}</th>{/each}</tr></thead>
                <tbody>{#each block.rows as row}<tr>{#each row as cell}<td>{@render spans(cell)}</td>{/each}</tr>{/each}</tbody>
            </table>
        {/if}
    {/each}
</div>
