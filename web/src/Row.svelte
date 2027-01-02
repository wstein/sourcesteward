<!-- One open Task in the three lines of the present viewer, its star beside them. -->
<script lang="ts">
    import Chip from "./Chip.svelte";
    import { focus } from "./focus.svelte.ts";
    import { marks } from "./lit.svelte.ts";
    import { activity, age, number, numbers, partial, people, rowKey, series, SHOWN, tone, type Entry } from "./model.ts";
    import { format } from "./route.ts";
    import Signs from "./Signs.svelte";
    import Subject from "./Subject.svelte";

    let { entry, now, open }: { entry: Entry; now: number; open: boolean } = $props();
    const task = $derived(entry.task);
    const work = $derived(task.work);
    const state = $derived(SHOWN[task.state]!);
    const colour = $derived(series(task.id));
    const who = $derived(people(task));
    const shown = $derived(age(task.since, now));
    const title = $derived(task.title ?? "Not readable");
    const bars = $derived(activity(task.activity, now));
    const chart = $derived("Activity over the last hour in fixed five-minute intervals (bar full at 10 events); actual counts: "
        + bars.map(bar => bar.count).join(", ") + "\n" + (shown ? "In this state for " + shown : "Time in state unknown"));
    const stated = (seconds: number | null) => seconds === null ? "unknown" : new Date(seconds * 1000).toLocaleString();
    const said = $derived(numbers(task));
    const words = $derived([
        title, "Task " + task.id, entry.repo.name, state.label, who, ...said,
        "Stream " + (task.stream ?? "unknown"), task.worktree ? "checkout " + task.worktree : "no checkout here",
        "created " + stated(task.created_at), "claimed " + stated(task.claimed_at),
        shown ? "in this state for " + shown : "time in state unknown",
    ].join("\n"));
    const marked = $derived(focus.has(task.id));
    const mark = $derived((marked ? "Remove star" : "Star") + ": " + task.short);
    const records = $derived(task.records ?? (task.state === "planned" ? 0 : null));
    // Lines of a known zero read as one; unknown and unread ones keep their two places.
    const none = $derived(work?.added === 0 && work?.removed === 0);
    // Without a checkout here every number stands for the Records only.
    const rest = $derived(partial(work) ? "+?" : "");
</script>

<li class="side-item" onpointerenter={event => { if (event.pointerType === "mouse") marks.side = rowKey(entry); }} onpointerleave={() => { marks.side = null; }}>
    <a class="side-change" href={format({ repo: entry.repo.key, task: task.id, tab: "records", commit: null })} aria-current={open ? "true" : undefined} data-lit={marks.row === rowKey(entry) ? "" : undefined} title={words} style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%" data-series>
        <span class="side-heading"><span class="side-title" {title}><Subject {title} /></span></span>
        <span class="side-meta">
            <span class="change-id side-chip-room" data-series aria-hidden="true">{task.short}</span>
            <span class="side-person" title={who}>
                <Signs {task} words={who} />
                <span class="side-agent">{task.holder ?? task.finished_by ?? ""}</span>
            </span>
            <span class="change-review-badge" data-status-tone={state.tone} title={state.hint ?? state.label} aria-label={state.hint ?? state.label}>{state.badge}</span>
            <span class="side-activity" role="img" title={chart} aria-label={chart}>
                {#each bars as bar}<span class="activity-bar" style:height="{bar.height}px"></span>{/each}
            </span>
            <span class="side-age" data-tone={tone(task.state, task.since, now)}>{shown || "–"}</span>
        </span>
        <span class="side-sub">
            <span class="side-where" title={entry.repo.name}>
                <svg class="side-book" viewBox="0 0 12 14" aria-hidden="true"><path d="M10 1H3Q1 1 1 3V11Q1 13 3 13H10ZM1 11Q1 9 3 9H10" /></svg>
                <span class="side-repository">{entry.repo.name}</span>
            </span>
            <span class="change-count" title={said[0]} aria-label={said[0]}>
                <svg viewBox="0 0 14 12" width="12" height="11" aria-hidden="true"><path d="M0 6h4m6 0h4M10 6a3 3 0 1 0-6 0a3 3 0 1 0 6 0" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{records ?? "?"}{rest}{#if work?.unassigned}<span class="change-unsaved">+{work.unassigned}</span>{:else if work?.unassigned === null}+?{/if}
            </span>
            <span class="side-files" title={said[1]} aria-label={said[1]}>
                <svg class="side-page" viewBox="0 0 12 14" width="9" height="11" aria-hidden="true"><path d="M1 1h6l4 4v8H1z M7 1v4h4" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>
                <span>{number(work === null ? undefined : work.files)}{rest}{#if work?.unsaved}<span class="change-unsaved">+{work.unsaved}</span>{/if}</span>
            </span>
            <span class="side-lines" title={work?.unsaved ? "Numbers include work not saved" : said[2]} aria-label={said[2]}>
                {#if none && !rest}+0/−0{:else}<span class={work?.added == null ? "" : "add"}>+{number(work === null ? undefined : work.added)}</span>/<span class={work?.removed == null ? "" : "del"}>−{number(work === null ? undefined : work.removed)}</span>{rest}{/if}
            </span>
        </span>
    </a>
    <!-- Over its place in the row: a button cannot stand inside the link. -->
    <span class="side-chip" style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%"><Chip id={task.id} short={task.short} title={task.title ?? "Not readable"} href={format({ repo: entry.repo.key, task: task.id, tab: "records", commit: null })} /></span>
    <button type="button" class="focus-star" aria-pressed={marked} aria-label={mark} title={mark.split(":")[0]} onclick={() => focus.toggle(task.id)}>
        <svg class="focus-star-icon" viewBox="0 0 16 16" aria-hidden="true"><path class="focus-star-shape" d="M8 1.2 L10.1 5.7 L15 6.3 L11.4 9.7 L12.3 14.6 L8 12.2 L3.7 14.6 L4.6 9.7 L1 6.3 L5.9 5.7 Z" /></svg>
    </button>
</li>
