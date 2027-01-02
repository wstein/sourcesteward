<!-- The open work on the left, on the right the page the address names, the Tasks without one. The server says what is
     true. -->
<script lang="ts">
    import { prefixed } from "./prefix.ts";
    import { onMount } from "svelte";
    import type { Overview } from "./api.gen.ts";
    import Backlog from "./Backlog.svelte";
    import { parseBacklog, formatBacklog, sourceFor } from "./backlog.ts";
    import Browse from "./Browse.svelte";
    import FileView from "./FileView.svelte";
    import Fold from "./Fold.svelte";
    import { folds } from "./folds.svelte.ts";
    import Log from "./Log.svelte";
    import LogFilter from "./LogFilter.svelte";
    import { NO_FILTER } from "./log.ts";
    import { focus } from "./focus.svelte.ts";
    import { entries, groups, ORDERS, rowKey, unavailable, type Order } from "./model.ts";
    import Repos from "./Repos.svelte";
    import Records from "./Records.svelte";
    import RecordsFilter from "./RecordsFilter.svelte";
    import RecordView from "./RecordView.svelte";
    import { files, filesPage, formatFiles, formatLog, formatRecords, parse, parseChooser, parseFiles, parseLog, parseRecords, records, recordsPage, shownRepo, switched, type Chooser } from "./route.ts";
    import Row from "./Row.svelte";
    import TaskView from "./TaskView.svelte";
    import Waits from "./Waits.svelte";

    // The name of this page stands in index.html alone.
    const NAME = document.title;
    const ORDER_KEY = "stw-overview-order";
    const remembered = (): Order => {
        try {
            const found = localStorage.getItem(ORDER_KEY);
            return ORDERS.some(([key]) => key === found) ? found as Order : "state";
        } catch { return "state"; }
    };

    let overview = $state<Overview | null>(null);
    let trouble = $state("");
    // Set while the page could not be drawn: draws it again from the next answer.
    let redraw: (() => void) | null = null;
    let order = $state(remembered());
    let now = $state(Date.now());

    let route = $state(parse(location.hash));
    let backlog = $state(parseBacklog(location.hash));
    let filter = $state(parseLog(location.hash));
    let graph = $state(parseRecords(location.hash));
    let browsed = $state(parseFiles(location.hash));
    // Where "Go to" leads, told by the list.
    let jumps = $state.raw<{ name: string; record: string }[]>([]);
    let choosing = $state(parseChooser(location.hash));
    // The repository a person chose, empty for all of them. A page that names one does not change the choice.
    const REPO_KEY = "stw-monitor-repository";
    let chosen = $state((() => { try { return localStorage.getItem(REPO_KEY) ?? ""; } catch { return ""; } })());
    const served = $derived(overview?.repositories.map(repo => repo.key) ?? []);
    const shown = $derived(shownRepo(served, (route ?? graph ?? browsed ?? backlog)?.repo, chosen));
    const repository = $derived(overview?.repositories.find(repo => repo.key === shown));
    // The Tasks list those of the chosen repository alone.
    const listed = $derived(overview && repository ? { ...overview, repositories: [repository] } : overview);
    function select(key: string) {
        chosen = key;
        try { localStorage.setItem(REPO_KEY, key); } catch { /* not remembered */ }
    }
    function choosePage(key: string) {
        select(key);
        // Only a page of a repository moves with it; its own filter stays as it is.
        if (backlog) location.hash = formatBacklog({ ...backlog, repo: key, number: null });
        else if (graph) location.hash = key ? formatRecords(switched(graph, key)) : "#records";
        else if (browsed) location.hash = filesPage(key);
        else if (choosing) location.hash = pageOf(choosing, key);
        else if (route) location.hash = logAddress;
        drawer = false;
    }
    const pageOf = (page: Chooser, key: string) => page === "records" ? recordsPage(key) : filesPage(key);
    // With one repository there is nothing to choose.
    $effect(() => { if (choosing && served.length === 1) location.replace(pageOf(choosing, served[0])); });
    // The head line leads back to the filter that was last shown.
    let logAddress = $state(formatLog(parseLog(location.hash) ?? NO_FILTER));
    // How often the server told of a change: what is open reads again.
    let version = $state(0);
    const HIDDEN_KEY = "stw-overview-side-hidden";
    let folded = $state((() => { try { return localStorage.getItem(HIDDEN_KEY) === "true"; } catch { return false; } })());
    // Below 1000 px the overview lies over an open Task, asked for by its button.
    let drawer = $state(false);
    function fold(next: boolean) {
        folded = next;
        try { localStorage.setItem(HIDDEN_KEY, String(next)); } catch { /* not remembered */ }
    }
    function navigate() {
        route = parse(location.hash);
        backlog = parseBacklog(location.hash);
        filter = parseLog(location.hash);
        graph = parseRecords(location.hash);
        browsed = parseFiles(location.hash);
        choosing = parseChooser(location.hash);
        if (filter) logAddress = formatLog(filter);
        drawer = false;
    }

    // The Tasks are the start page: every address that names no other page leads to them.
    const log = $derived(route || graph || browsed || choosing || backlog ? null : filter ?? NO_FILTER);
    const work = $derived(overview ? entries(overview) : []);
    const grouped = $derived(groups(work, order, now, focus.has));

    function choose(next: Order) {
        order = next;
        try { localStorage.setItem(ORDER_KEY, next); } catch { /* not remembered */ }
    }

    let reading = 0;
    async function read() {
        const mine = ++reading;
        try {
            const answer = await fetch("/api/v1/overview", { cache: "no-store" });
            if (!answer.ok) throw new Error(String(answer.status));
            const found: Overview = await answer.json();
            // A slower, older answer must not replace a newer one.
            if (mine !== reading) return;
            overview = found;
            trouble = "";
            redraw?.();
        } catch (error) {
            if (mine === reading) trouble = String(error);
        }
        now = Date.now();
    }

    onMount(() => {
        let events: EventSource | null = null;
        // A hidden page asks nothing; shown again, the first event makes it read at once.
        const listen = () => {
            events?.close();
            events = null;
            if (document.hidden) return;
            events = new EventSource("/api/v1/events");
            events.addEventListener("changed", () => { version++; read(); });
            events.onerror = () => { trouble = "no events"; };
        };
        document.addEventListener("visibilitychange", listen);
        listen();
        read();
        const clock = setInterval(() => { now = Date.now(); }, 30000);
        return () => {
            clearInterval(clock);
            document.removeEventListener("visibilitychange", listen);
            events?.close();
        };
    });
</script>

<svelte:head><title>{NAME} · {backlog ? backlog.number ? "W" + backlog.number : "Backlog" : route ? route.task.slice(0, 4) : graph || choosing === "records" ? "Records" : browsed || choosing ? "Files" : "Tasks"}</title></svelte:head>
<svelte:window onhashchange={navigate} onkeydown={event => { if (event.key === "Escape") drawer = false; }} />

<div class="toolbar">
    <div class="bar-row nav-row">
        <div class="workspace-nav"><span class="app-name">{NAME}{overview?.workspace && overview.repositories.length > 1 ? " · " + overview.workspace : ""}</span>
            <nav aria-label="Workspace"><a href="#backlog" aria-current={backlog ? "page" : undefined}>Backlog</a></nav></div>
        {#if overview?.repositories.length}
            <nav class="repo-nav" aria-label="Repository">
                {#if served.length > 1}
                    <select class="repo-select" aria-label="Repository" value={shown} onchange={event => choosePage(event.currentTarget.value)}>
                        <option value="">All repositories</option>
                        {#each overview.repositories as repo (repo.key)}<option value={repo.key}>{repo.name}</option>{/each}
                    </select>
                {:else}
                    <span class="repo-name" title="Repository">{overview.repositories[0].name}</span>
                {/if}
                <a href={logAddress} aria-current={log ? "page" : undefined}>Tasks</a>
                <a href={recordsPage(shown)} aria-current={graph || choosing === "records" ? "page" : undefined}>Records</a>
                <a href={filesPage(shown)} aria-current={browsed || choosing === "files" ? "page" : undefined}>Files</a>
            </nav>
        {/if}
    </div>
    {#if log}<LogFilter filter={log} />{/if}
    {#if graph && !graph.record}<RecordsFilter at={graph} {jumps} />{/if}
</div>
<div id="shell" data-side={folded ? "folded" : "shown"} data-drawer={drawer ? "open" : "closed"}>
<nav id="side" aria-label="Active work">
{#if trouble}
    <p class="side-note wait-warning" role="status">stw serve does not answer ({trouble}){overview ? "; this is what it said before" : ""}.</p>
{/if}
<svelte:boundary onerror={(_, reset) => { redraw = () => { redraw = null; reset(); }; }}>
{#if !overview}
    {#if !trouble}<p class="side-note" role="status">Reading…</p>{/if}
{:else}
    <Waits repos={overview.repositories} />
    <Fold id="work" title="Active Work · {work.length}">
        {#snippet end()}
            <button type="button" class="side-fold" title="Hide the active work" aria-label="Hide the active work" onclick={() => fold(true)}>«</button>
            <button type="button" class="drawer-close" title="Close the active work" aria-label="Close the active work" onclick={() => { drawer = false; }}>×</button>
        {/snippet}
        {#snippet extra()}
            <div class="side-order" role="group" aria-label="Order of the active work">
                {#each ORDERS as [key, label]}
                    <button type="button" class="side-order-button" aria-pressed={order === key} onclick={() => choose(key)}>{label}</button>
                {/each}
            </div>
        {/snippet}
        <ul class="work-list" {@attach prefixed(work.map(entry => entry.task.title ?? ""))}>
            {#each grouped as group (order + group.key)}
                {const id = $derived("group:" + order + ":" + group.key)}
                <li class="side-group">
                    <div class="side-group-head">
                        <button type="button" class="fold" aria-expanded={folds.open(id)} onclick={() => folds.toggle(id)}>
                            <span class="side-group-name">{folds.open(id) ? "▾ " : "▸ "}{group.title}</span>
                            <span class="side-count">{group.entries.length}</span>
                        </button>
                    </div>
                    {#if folds.open(id)}
                        <ul>
                            {#each group.entries as entry (rowKey(entry))}
                                <Row {entry} {now} open={route?.repo === entry.repo.key && route.task === entry.task.id} />
                            {/each}
                        </ul>
                    {/if}
                </li>
            {:else}
                <li class="side-group"><span class="side-note">No open Tasks.</span></li>
            {/each}
        </ul>
    </Fold>
    <Fold id="repos" title="Repositories" count={overview.repositories.length}>
        <Repos repos={overview.repositories} selected={shown} choose={choosePage} />
    </Fold>
    <p class="side-note version">stw {overview.version}. Not shown yet: {unavailable(overview.unavailable)}.</p>
{/if}
    {#snippet failed(error)}
        <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
    {/snippet}
</svelte:boundary>
</nav>
<div class="side-buttons">
    <button type="button" class="side-unfold" title="Show the active work" aria-label="Show the active work" onclick={() => fold(false)}>»</button>
    <button type="button" class="side-open" title="Show the active work" aria-label="Show the active work" aria-expanded={drawer} onclick={() => { drawer = !drawer; }}>☰ Work</button>
</div>
<main id="task">
    {#if backlog}
        <svelte:boundary>
            <Backlog at={backlog} repo={sourceFor(overview, backlog.repo || shown)} {overview} {version} />
            {#snippet failed(error)}<p class="side-note wait-warning" role="alert">This backlog cannot show the answer of stw serve: {String(error)}</p>{/snippet}
        </svelte:boundary>
    {:else if route}
        <p class="task-close"><a href={logAddress}>Close</a></p>
        {#key route.repo + "/" + route.task}
            <svelte:boundary>
                <TaskView {route} {version} />
                {#snippet failed(error)}
                    <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
                {/snippet}
            </svelte:boundary>
        {/key}
    {:else if browsed}
        <svelte:boundary>
            {#key browsed.repo + "/" + browsed.single}
                {#if browsed.single && browsed.record}{#key browsed.path + browsed.record}<FileView at={browsed} record={browsed.record} {version} />{/key}
                {:else}<Browse at={browsed} {version} />{/if}
            {/key}
            {#snippet failed(error)}
                <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
            {/snippet}
        </svelte:boundary>
    {:else if graph}
        <svelte:boundary>
            {#key graph.repo}
                {#if graph.record}<RecordView at={graph} {version} />{:else}<Records at={graph} {version} {overview} onjumps={to => { jumps = to; }} />{/if}
            {/key}
            {#snippet failed(error)}
                <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
            {/snippet}
        </svelte:boundary>
    {:else if choosing}
        <h1 class="choose-title">{choosing === "records" ? "Records" : "Files"}: choose a repository</h1>
        <ul class="choose-repo">
            {#each overview?.repositories ?? [] as repo (repo.key)}
                <li><a href={pageOf(choosing, repo.key)} onclick={() => select(repo.key)}>{repo.name}</a></li>
            {/each}
        </ul>
    {:else if log}
        {#if listed}
            <svelte:boundary>
                <Log overview={listed} filter={log} />
                {#snippet failed(error)}
                    <p class="side-note wait-warning" role="alert">This page cannot show the answer of stw serve: {String(error)}</p>
                {/snippet}
            </svelte:boundary>
        {:else}
            <p class="side-note" role="status">{trouble ? "stw serve does not answer (" + trouble + ")." : "Reading…"}</p>
        {/if}
    {/if}
</main>
</div>

<style>
    .workspace-nav { display: flex; align-items: center; gap: .9rem; }
    .workspace-nav a { color: inherit; text-decoration: none; padding: .1rem 0; border-bottom: 2px solid transparent; }
    .workspace-nav a[aria-current="page"] { border-bottom-color: currentColor; font-weight: 600; }
    .workspace-nav a:focus-visible { outline: 2px solid var(--ink); outline-offset: 3px; }
    @media (forced-colors: active) { .workspace-nav a:not([aria-current="page"]) { border-bottom-color: Canvas; } }
</style>
