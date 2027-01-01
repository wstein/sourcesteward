<!-- One line per repository: open Tasks, branch, changed files, behind and ahead. -->
<script lang="ts">
    import type { WebRepository } from "./api.gen.ts";
    import Copy from "./Copy.svelte";
    import { number, open, repoTone } from "./model.ts";

    let { repos, selected, choose }: { repos: WebRepository[]; selected: string | undefined; choose: (key: string) => void } = $props();
    
    const words = (repo: WebRepository) => [
        repo.name, repo.branch ?? "no Git branch",
        repo.upstream === null ? "No upstream" : repo.behind === null ? "Unreadable status"
            : repo.behind + " behind, " + repo.ahead + " ahead of " + repo.upstream,
        repo.files === null ? "" : repo.files + " changed files",
        repo.registered ? "" : "no stw init",
        repo.problem ?? "",
        "Last fetch: " + (repo.fetched_at === null ? "unknown" : new Date(repo.fetched_at * 1000).toLocaleString()),
    ].filter(Boolean).join(" · ");
</script>

{#snippet arrow(d: string)}
    <svg class="side-arrow" viewBox="1 0 10 14" width="7.5" height="10.5" aria-hidden="true"><path {d} fill="none" stroke="currentColor" stroke-width="1.3" /></svg>
{/snippet}

<ul class="side-group">
    {#each repos as repo (repo.key)}
        {const count = $derived(open(repo).length)}
        <li class="side-repo" data-tone={repoTone(repo)}>
            <button type="button" class="side-repo-name" title={words(repo)} aria-pressed={selected === repo.key} onclick={() => choose(repo.key)}>
                <span>{repo.name}</span>
                <span class={count ? "side-count" : ""}>{count || ""}</span>
                <span class="side-light" aria-hidden="true">●</span>
                <span class="side-branch side-branch-room" aria-hidden="true">{repo.branch ?? ""}</span>
                <span class="side-mark">
                    {#if repo.files}
                        <svg class="side-page" viewBox="0 0 12 14" width="9" height="11" aria-hidden="true"><path d="M1 1h6l4 4v8H1z M7 1v4h4" fill="none" stroke="currentColor" stroke-width="1.3" /></svg><span class="change-unsaved">+{number(repo.files)}</span>
                    {/if}
                </span>
                {#if repoTone(repo) === "bad" && repo.behind === null}
                    <span class="side-behind">⚠︎</span><span class="side-ahead"></span>
                {:else}
                    <span class="side-behind">{@render arrow("M6 1v12 M2 9l4 4 4-4")}<span class="side-sync-count">{repo.upstream === null ? "–" : number(repo.behind)}</span></span>
                    <span class="side-ahead">{@render arrow("M6 13V1 M2 5l4-4 4 4")}<span class="side-sync-count">{repo.upstream === null ? "–" : number(repo.ahead)}</span></span>
                {/if}
            </button>
            {#if repo.branch}
                <!-- The same columns over the button: the name of the branch with its sign. -->
                <span class="side-repo-over">
                    <Copy value={repo.branch} label="Copy the name {repo.branch}">
                        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
                        <span class="side-branch" title={repo.branch} onclick={() => choose(repo.key)}>{repo.branch}</span>
                    </Copy>
                </span>
            {/if}
            {#if repo.problem}<span class="side-note wait-warning">{repo.problem}</span>{/if}
        </li>
    {/each}
</ul>
