<!-- The copy sign of the page, the only one. Around an id or a path it takes no room: it lies inside, over the end
     of what it copies, which gives way, and shows under the pointer or the keyboard. Where nothing can hover it
     stands beside. It always copies the full value. Without content it is a button of its own. -->
<script lang="ts">
    import type { Snippet } from "svelte";

    let { value, label, chip = false, children }: { value: string; label: string; chip?: boolean; children?: Snippet } = $props();
    let status = $state<"copied" | "failed" | undefined>();
    // After a copy the sign leaves, under the pointer too, until the pointer or the focus moves on.
    let done = $state(false);
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function copy() {
        done = false;
        try {
            await navigator.clipboard.writeText(value);
            status = "copied";
        } catch { status = "failed"; }
        clearTimeout(timer);
        // A failure stays long enough to be read.
        timer = setTimeout(() => { done = true; status = undefined; }, status === "failed" ? 6000 : 1000);
    }
    const back = () => { done = false; };
</script>

{#snippet button()}
    <button type="button" class="copy-icon" data-state={status} aria-label={label} title={status === "failed" ? "Not copied; select the text" : label} onclick={copy}>
        <svg class="copy-sheets" viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 5.5h8v8h-8z M3.5 10.5h-1v-8h8v1" /></svg>
        <svg class="copy-done" viewBox="0 0 16 16" aria-hidden="true"><path d="M3 8.5l3.5 3.5L13 4.5" /></svg>
        <svg class="copy-failed" viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
    </button>
    <span class="sr-only" role="status">{status === "failed" ? "Not copied; select the text" : status === "copied" ? "Copied" : ""}</span>
{/snippet}

{#if children}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <span class="copyable" data-chip={chip || undefined} data-done={done || undefined} onpointerleave={back} onfocusout={back}>
        <span class="copyable-text">{@render children()}</span>
        {@render button()}
    </span>
{:else}
    {@render button()}
{/if}
