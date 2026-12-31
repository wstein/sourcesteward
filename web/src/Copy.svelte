<!-- The copy icon of the present viewer: a tick for a second once the text is on the clipboard. -->
<script lang="ts">
    let { value, label }: { value: string; label: string } = $props();
    let state = $state<"copied" | "failed" | undefined>();
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function copy() {
        try {
            await navigator.clipboard.writeText(value);
            state = "copied";
        } catch { state = "failed"; }
        clearTimeout(timer);
        timer = setTimeout(() => { state = undefined; }, 1000);
    }
</script>

<button type="button" class="copy-icon" data-state={state} aria-label={label} title={state === "failed" ? "Not copied; select the text" : label} onclick={copy}>
    <svg class="copy-sheets" viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 5.5h8v8h-8z M3.5 10.5h-1v-8h8v1" /></svg>
    <svg class="copy-done" viewBox="0 0 16 16" aria-hidden="true"><path d="M3 8.5l3.5 3.5L13 4.5" /></svg>
</button>
