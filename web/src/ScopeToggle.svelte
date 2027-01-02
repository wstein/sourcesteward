<!-- The switch in the filter line of the Tasks and the Records: whether their prefixes show the scope. It changes the
     view only, so it stands apart from the filters and Clear leaves it alone. -->
<script lang="ts">
    import { scopes } from "./scopes.svelte.ts";
</script>

<button type="button" class="scope-toggle" aria-pressed={scopes.full} title={(scopes.full ? "Hide" : "Show") + " component scopes"} onclick={() => scopes.toggle()}>Scopes</button>
