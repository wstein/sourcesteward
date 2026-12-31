<!-- One open Task in the three lines of the present viewer. -->
<script lang="ts">
    import { age, series, STATES, tone, toolOf, type Entry } from "./model.ts";

    let { entry, now }: { entry: Entry; now: number } = $props();
    const task = $derived(entry.task);
    const state = $derived(STATES.find(([name]) => name === task.state)!);
    const colour = $derived(series(task.id));
    const tool = $derived(task.holder ? toolOf(task.holder) : undefined);
    const held = $derived(task.holder ? "held by " + task.holder + (tool ? " (" + tool[1] + ")" : "") : "held by nobody");
    const shown = $derived(age(task.since, now));
    const title = $derived(task.title ?? "Not readable");
    const stated = (seconds: number | null) => seconds === null ? "unknown" : new Date(seconds * 1000).toLocaleString();
    const words = $derived([
        title, "Task " + task.id, entry.repo.name, state[1],
        "Stream " + (task.stream ?? "unknown"), "held by " + (task.holder ?? "nobody"),
        task.worktree ? "checkout " + task.worktree : "no checkout here",
        "created " + stated(task.created_at), "claimed " + stated(task.claimed_at),
        shown ? "in this state for " + shown : "time in state unknown",
    ].join("\n"));
</script>

<li class="side-item">
    <div class="side-change" title={words} style:--series-hue={colour.hue} style:--series-lightness="{colour.lightness}%" data-series>
        <span class="side-heading"><span class="side-title">{title}</span></span>
        <span class="side-meta">
            <span class="change-id" data-series>{task.short}</span>
            <span class="side-person">
                <span class="side-signs">
                    <span class={["side-face", task.holder ? "side-works" : "side-nobody"]} title={held}>
                        {#if tool}
                            <span class="side-author claim-tool" data-tool={tool[0]}></span>
                        {:else if task.holder}
                            <span class="side-author" data-unknown>?</span>
                        {/if}
                    </span>
                </span>
                <span class="side-agent">{task.holder ?? ""}</span>
            </span>
            <span class="change-review-badge" data-status-tone={state[3]} title={state[1]}>{state[2]}</span>
            <span class="side-age" data-tone={tone(task.state, task.since, now)}>{shown || "–"}</span>
        </span>
        <span class="side-sub">
            <span class="side-where" title={entry.repo.name}>
                <svg class="side-book" viewBox="0 0 12 14" aria-hidden="true"><path d="M10 1H3Q1 1 1 3V11Q1 13 3 13H10ZM1 11Q1 9 3 9H10" /></svg>
                <span class="side-repository">{entry.repo.name}</span>
            </span>
            {#if task.records !== null}
                {const commits = $derived(task.records + (task.records === 1 ? " commit" : " commits"))}
                <span class="change-count" title={commits} aria-label={commits}>
                    <svg viewBox="0 0 14 12" width="12" height="11" aria-hidden="true"><path d="M0 6h4m6 0h4M10 6a3 3 0 1 0-6 0a3 3 0 1 0 6 0" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>{task.records}
                </span>
            {/if}
        </span>
    </div>
</li>
