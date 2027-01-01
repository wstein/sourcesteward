// How much room the list of Tasks leaves a title, and what gives way for it. It is measured on the list itself, so
// an open sidebar counts.
import type { Overview } from "./api.gen.ts";
import { LOGGED } from "./log.ts";

/** About 45 characters of a title, and the least that the railroad may leave of it, about 24. */
const TITLE = 330, BESIDE = 170;
/** The widest a name beside the signs takes, and what the column of the signs alone takes. */
const NAMED = 123, SIGNS = 45;

/** What the widest state badge of the list takes; a row that does not name its state takes none. */
export const stated = (overview: Overview): number => Math.max(0, ...overview.repositories.flatMap(repo => repo.tasks.map(
    task => LOGGED[task.state].silent ? 0 : LOGGED[task.state].badge.length * 6.8 + 20)));

/** The list of a phone 390 px wide. */
const PHONE = 362;
/** With several repositories the list up to that of a window 480 px wide: there the name beside the ID is cut short. */
const NAMES_CUT = 452;
/** Beside the railroad, whether the title of a two-line row takes a line of its own: on a phone, and where less than
 *  250 px are left of the list for the row. With several repositories also on a wider phone, for their names. */
export function titleAlone(room: number, rail: number, several = false): boolean {
    return room <= (several ? NAMES_CUT : PHONE) || room - rail < 250;
}

/** `two`: a Task takes two lines. `tight`: one line, and the names beside the signs are only read out, and the
 *  prefix of a title is drawn as its type alone. */
export function limits(room: number, overview: Overview, touch: boolean, rail = 0): { two: boolean; tight: boolean } {
    const several = overview.repositories.length > 1;
    const state = stated(overview);
    const name = several ? Math.max(0, ...overview.repositories.map(repo => repo.name.length * 7)) : 0;
    // Time, Record ID with its gap, state, star, count, chip, files and lines; where nothing hovers the copy signs
    // stand beside the IDs.
    const columns = 40 + 70 + state + 30 + 46 + 70 + 54 + 77 + (touch ? 50 : 0);
    const repository = (widest: number) => several ? Math.min(name, widest) + 6 : 0;
    // The railroad takes its room from the title, which a second line only gets back when little is left of it.
    const short = (title: number) => title < TITLE || title - rail < BESIDE;
    const two = room > 0 && (room < 600 || short(room - columns - repository(72) - SIGNS));
    const tight = !two && room > 0 && (room < 840 || short(room - columns - repository(96) - NAMED));
    return { two, tight };
}
