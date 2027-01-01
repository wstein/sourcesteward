<!-- One file at one Record: its text with line numbers or as a Markdown page, its lines by Record, its history. -->
<script lang="ts">
    import { untrack } from "svelte";
    import type { WebAnnotation, WebContent, WebHistory } from "./api.gen.ts";
    import Annotate from "./Annotate.svelte";
    import Copy from "./Copy.svelte";
    import History from "./History.svelte";
    import Markdown from "./Markdown.svelte";
    import { formatFiles, formatRecords, records, type FilesRoute, type View } from "./route.ts";
    import { lines, markdownName } from "./tree.ts";

    let { at, record, version }: { at: FilesRoute; record: string; version: number } = $props();

    // More lines than this are not drawn as a page.
    const PREVIEW = 3000;
    const NOTICE = {
        secret: "A file with a secret name: its content is not shown.",
        binary: "A binary file; it is not shown.",
        large: "More than 10,000 lines or 1 MiB; too long to show.",
        submodule: "A submodule has no file content here.",
        link: "A symbolic link has no file content here.",
        missing: "No file of this Record has this path.",
        unread: "The content cannot be read.",
    };

    type Answer = WebContent | WebAnnotation | WebHistory;
    let answered = $state.raw<{ from: string; page: Answer } | null>(null);
    let trouble = $state("");
    const markdown = $derived(markdownName(at.path ?? ""));
    const view = $derived<View>(markdown ? at.view ?? (at.line ? "file" : "preview") : at.view === "preview" ? "file" : at.view ?? "file");
    const what = $derived(view === "annotate" ? "annotate" : view === "history" ? "history" : "content");
    const source = $derived("/api/v1/files/" + at.repo + "/" + what + "?at=" + record + "&path=" + encodeURIComponent(at.path ?? ""));

    // The addresses that are being read, and those among them to read once more. A call that takes long is waited
    // for and not asked a second time beside itself.
    const reading = new Set<string>(), again = new Set<string>();
    let turn = $state(0);
    $effect(() => {
        const from = source, _ = [version, turn];
        // The lines of a file in one Record do not change.
        if (untrack(() => answered?.from === from && what === "annotate" && !trouble)) return;
        if (reading.has(from)) { again.add(from); return; }
        reading.add(from);
        const here = () => untrack(() => source) === from;
        fetch(from, { cache: "no-store" }).then(async answer => {
            if (!answer.ok) throw new Error(answer.status === 404 ? "This Record is not here." : "Could not read the file.");
            const next: Answer = await answer.json();
            if (here()) { answered = { from, page: next }; trouble = ""; }
        }).catch(error => { if (here()) trouble = error.message; }).finally(() => {
            reading.delete(from);
            if (again.delete(from)) turn += 1;
        });
    });

    // An answer to another view is not drawn while this one is read.
    const got = $derived(answered?.from === source ? answered.page : null);
    const page = $derived(what === "content" ? got as WebContent | null : null);
    const blamed = $derived(what === "annotate" ? got as WebAnnotation | null : null);
    const past = $derived(what === "history" ? got as WebHistory | null : null);
    const found = $derived(page?.kind === "text" ? lines(page.body ?? "") : []);
    const long = $derived(found.length > PREVIEW);
    const to = (next: Partial<FilesRoute>) => formatFiles({ ...at, ...next });
    // A page of one file begins at its top, or at the line its address names.
    const wanted = (node: HTMLElement) => { node.scrollIntoView({ block: "center" }); };
    $effect(() => { if (at.single && !at.line) scrollTo(0, 0); });
</script>

<article class="file-page">
    {#if at.single}<p class="task-close record-back"><a href={formatRecords({ ...records(at.repo), record })}>← Record</a></p>{/if}
    <div class="file-page-head">
        <h2><Copy value={at.path ?? ""} label="Copy the path"><code>{at.path}</code></Copy></h2>
        {#if at.single}<Copy value={record} label="Copy the Record ID"><code class="file-at" title={record}>{record.slice(0, 8)}</code></Copy>{/if}
        <span class="diff-tools" role="group" aria-label="View of {at.path}">
            {#each [["Preview", "preview"], ["File", "file"], ["Annotate", "annotate"], ["History", "history"]] as const as [name, key]}
                {#if key !== "preview" || markdown}<a class="layout-button" aria-current={view === key ? "true" : undefined} href={to({ view: key, line: null })}>{name}</a>{/if}
            {/each}
        </span>
    </div>
    {#if trouble}<p class="side-note wait-warning" role="status">{trouble}</p>{/if}
    {#if !got}
        {#if !trouble}<p class="side-note" role="status">{view === "history" ? "Reading history…" : view === "annotate" ? "Reading annotation…" : "Reading file…"}</p>{/if}
    {:else if past}
        <History {at} page={past} />
    {:else if blamed}
        {#if blamed.kind !== "text"}<p class="side-note">{NOTICE[blamed.kind]}</p>
        {:else if !blamed.body}<p class="side-note">The file is empty.</p>
        {:else}<Annotate {at} page={blamed} />{/if}
    {:else if page && page.kind !== "text"}
        <p class="side-note">{NOTICE[page.kind]}{#if page.submodule}{" "}<Copy value={page.submodule} label="Copy the Record ID"><code>{page.submodule}</code></Copy>{/if}</p>
    {:else if page && !found.length}
        <p class="side-note">The file is empty.</p>
    {:else if page && view === "preview" && !long}
        <Markdown text={page.body ?? ""} document />
    {:else if page}
        {#if view === "preview"}<p class="side-note">Too long for the preview; the source is shown.</p>{/if}
        <div class="source" style:--digits="{String(found.length).length}ch">
            {#each found as line, index}
                {#if at.line === index + 1}
                    <div class="source-line" data-wanted="true" {@attach wanted}><a class="source-number" href={to({ view: at.view, line: index + 1 })}>{index + 1}</a><span class="source-code">{line}</span></div>
                {:else}
                    <div class="source-line"><a class="source-number" href={to({ view: markdown ? "file" : null, line: index + 1 })}>{index + 1}</a><span class="source-code">{line}</span></div>
                {/if}
            {/each}
        </div>
    {/if}
</article>
