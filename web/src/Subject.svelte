<!-- A title with its convention prefix in the column of its list, or as it is. The prefix stays one piece of unseen
     text for a screen reader and for copying; what the list has room for is drawn over it from CSS. -->
<script lang="ts">
    import { convention, measured } from "./prefix.ts";

    let { title }: { title: string } = $props();
    const found = $derived(convention(title));
</script>

<span class="kind-column"><span class="kind-short"></span>{#if found}<span class="kind" data-kind={found.kind} data-breaking={found.breaking || undefined}><span class="kind-text">{found.prefix}</span><span class="kind-drawn" aria-hidden="true" {@attach measured}><i class="kind-type" data-text={found.type}></i>{#if found.scope}<i class="kind-scope" data-text="("></i><wbr><i class="kind-scope kind-name" data-text={found.scope}></i><i class="kind-scope" data-text=")"></i>{/if}{#if found.breaking}<i class="kind-bang" data-text="!"></i>{/if}<i class="kind-mark" data-text=":"></i></span></span>{/if}</span>{#if found}{" "}<span class="title-text">{found.rest}</span>{:else}<span class="kind-gap">{" "}</span><span class="title-text">{title}</span>{/if}
