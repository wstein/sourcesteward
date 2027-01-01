// How much room the list of Tasks leaves a title, and what gives way for it. It is measured on the list itself, so
// an open sidebar counts.
import type { Overview } from "./api.gen.ts";
import { LOGGED } from "./log.ts";

/** About 45 characters of a title. */
const TITLE = 330;
/** The widest a name beside the signs takes, and what the column of the signs alone takes. */
const NAMED = 123, SIGNS = 45;

/** `two`: a Task takes two lines. `tight`: one line, and the names beside the signs are only read out, as is the
 *  word "copies", and the prefix of a title is drawn as its type alone. */
export function limits(room: number, overview: Overview, touch: boolean): { two: boolean; tight: boolean } {
    const several = overview.repositories.length > 1;
    const widest = (copies: number) => Math.max(0, ...overview.repositories.flatMap(repo => repo.tasks.map(
        task => LOGGED[task.state].badge.length * 6.8 + 20 + (task.copied ? copies : 0))));
    // "copies" leaves before a Task takes two lines, so it does not count for that.
    const state = widest(0), said = widest(45);
    const name = several ? Math.max(0, ...overview.repositories.map(repo => repo.name.length * 7)) : 0;
    // Time, Record ID with its gap, state, star, count, chip, files and lines; where nothing hovers the copy signs
    // stand beside the IDs.
    const columns = 40 + 70 + 30 + 46 + 70 + 54 + 77 + (touch ? 50 : 0);
    const repository = (widest: number) => several ? Math.min(name, widest) + 6 : 0;
    const two = room > 0 && (room < 600 || room - columns - state - repository(72) - SIGNS < TITLE);
    const tight = !two && room > 0 && (room < 840 || room - columns - said - repository(96) - NAMED < TITLE);
    return { two, tight };
}
