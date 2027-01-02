<script lang="ts">
    import type { WebWorkItemPage } from "./api.gen.ts";
    import { formatBacklog, reference, usableItem, type BacklogRoute } from "./backlog.ts";
    import WorkChip from "./WorkChip.svelte";
    import Chip from "./Chip.svelte";
    import Markdown from "./Markdown.svelte";
    import { format } from "./route.ts";
    import { SHOWN } from "./model.ts";
    let { at, repo, version }: { at: BacklogRoute; repo: string; version: number } = $props();
    let page = $state<WebWorkItemPage | null>(null);
    let trouble = $state("");
    let lastSource = "";
    $effect(() => {
        const source = "/api/v1/work-items/" + repo + "/" + at.number, _ = version;
        let stale = false;
        if (source !== lastSource) { page = null; lastSource = source; }
        trouble = "";
        fetch(source, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error("This work item or its fixed place cannot be read.");
            const found: WebWorkItemPage = await answer.json();
            if (found.api !== "v1" || !usableItem(found.item) || found.item.number !== at.number || !Array.isArray(found.tasks))
                throw new Error("stw serve answered in another form; reload the page.");
            if (!stale) page = found;
        }).catch(error => { if (!stale) trouble = String(error.message); });
        return () => { stale = true; };
    });
</script>
<p class="backlog-back"><a href={formatBacklog({ ...at, number: null })}>← Backlog</a></p>
{#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
{#if !page}<p class="side-note" role="status">Reading work item…</p>
{:else}
    <article class="wi-detail">
        <header>
            <p class="eyebrow">Work item · {reference(page.item.number)}</p>
            <h1><WorkChip number={page.item.number} /><span>{page.item.title ?? "Not readable"}</span></h1>
            <p class="facts"><span class="state" data-closed={page.item.state === "closed"}>{page.item.state ?? "State unknown"}</span><span>{page.item.priority ?? "Priority unknown"}</span></p>
        </header>
        {#if page.item.problem}<p class="wait-warning" role="status">{page.item.problem}</p>
        {:else if page.item.description}<Markdown text={page.item.description} />
        {:else}<p class="side-note">No description.</p>{/if}
        <section class="linked-tasks" aria-labelledby="linked-heading">
            <h2 id="linked-heading">Linked Tasks <span class="count">{page.tasks_problem ? page.tasks.length ? page.tasks.length + "+?" : "?" : page.tasks.length}</span></h2>
            <p class="side-note">Only Tasks from the served repositories are listed. Tasks in other repositories may also link this item.</p>
            {#if page.tasks_problem}<p class="wait-warning" role="status">{page.tasks_problem}</p>{/if}
            <ul>
                {#each page.tasks as task (task.repository + task.task)}
                    {const href = $derived(format({ repo: task.repository, task: task.task, tab: "records", commit: null }))}
                    <li><Chip id={task.task} short={task.short} {href} /><a class="task-title" {href}>{task.title ?? "Not readable"}</a><span class="task-state">{SHOWN[task.state]?.label ?? task.state}</span><span class="repo">{task.repository_name}</span></li>
                {:else}<li class="side-note">{page.tasks_problem ? "Linked Tasks are not known completely." : "No linked Task in the served repositories."}</li>{/each}
            </ul>
        </section>
    </article>
{/if}
<style>
    .backlog-back { display: block; padding: .8rem 1.5rem 0; margin: 0; font-size: .85rem; }
    .wi-detail { max-width: 66rem; padding: 1.3rem 1.5rem 2rem; }
    .eyebrow { color: var(--muted); font-size: .75rem; letter-spacing: .06em; text-transform: uppercase; margin: 0 0 .65rem; }
    h1 { display: flex; align-items: baseline; gap: .75rem; font-size: 1.5rem; line-height: 1.35; margin: 0; overflow-wrap: anywhere; }
    .facts { display: flex; align-items: center; gap: .75rem; margin: .8rem 0 1.8rem; font-size: .85rem; }
    .state { background: var(--branch-bg); color: var(--branch-fg); border-radius: .3rem; padding: .15rem .5rem; text-transform: capitalize; }
    .state[data-closed="true"] { background: var(--quiet-bg); color: var(--quiet-fg); }
    .linked-tasks { border-top: 1px solid var(--line); margin-top: 2rem; padding-top: 1rem; }
    h2 { margin: 0 0 .4rem; font-size: 1.05rem; } .count { color: var(--muted); font-size: .8rem; font-weight: normal; }
    ul { list-style: none; padding: 0; margin: 1rem 0 0; }
    li { display: flex; align-items: baseline; gap: .65rem; border-top: 1px solid var(--line); padding: .65rem 0; flex-wrap: wrap; }
    .task-title { flex: 1; min-width: 9rem; overflow-wrap: anywhere; } .task-state, .repo { color: var(--muted); font-size: .78rem; }
    @media (max-width: 600px) { .backlog-back { padding-inline: .75rem; } .wi-detail { padding: 1rem .75rem 2rem; } h1 { flex-wrap: wrap; gap: .55rem; font-size: 1.3rem; } h1 > span { flex-basis: 100%; } .facts { margin-bottom: 1.25rem; } }
</style>
