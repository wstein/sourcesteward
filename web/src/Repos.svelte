<!-- One line per repository: open Tasks, branch, changed files, behind and ahead. -->
<script lang="ts">
    import type { WebRepository } from "./api.gen.ts";
    import { open, repoTone } from "./model.ts";

    let { repos }: { repos: WebRepository[] } = $props();
    const number = (value: number | null) => value === null ? "–" : value > 999 ? "999+" : String(value);
    const words = (repo: WebRepository) => [
        repo.name, repo.branch ?? "no branch",
        repo.upstream === null ? "No upstream" : repo.behind === null ? "Unreadable status"
            : repo.behind + " behind, " + repo.ahead + " ahead of " + repo.upstream,
        repo.files === null ? "" : repo.files + " changed files",
        repo.registered ? "" : "no stw init",
        repo.problem ?? "",
        "Last fetch: " + (repo.fetched_at === null ? "unknown" : new Date(repo.fetched_at * 1000).toLocaleString()),
    ].filter(Boolean).join(" · ");
</script>

<ul class="side-group">
    {#each repos as repo (repo.key)}
        {const count = $derived(open(repo).length)}
        <li class="side-repo" data-tone={repoTone(repo)}>
            <div class="side-repo-name" title={words(repo)}>
                <span>{repo.name}</span>
                <span class={count ? "side-count" : ""}>{count || ""}</span>
                <span class="side-light" aria-hidden="true">●</span>
                <span class="side-branch">{repo.branch ?? ""}</span>
                <span class="side-mark">{repo.files ? "+" + number(repo.files) : ""}</span>
                <span class="side-behind">↓{number(repo.behind)}</span>
                <span class="side-ahead">↑{number(repo.ahead)}</span>
            </div>
            {#if repo.problem}<span class="side-note wait-warning">{repo.problem}</span>{/if}
        </li>
    {/each}
</ul>
