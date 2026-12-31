// Puts the licence of the bundled Svelte runtime beside it, then records the sources and the files of the committed
// build in dist/. A Rust test compares this without Node.
import { createHash } from "node:crypto";
import { copyFileSync, readFileSync, readdirSync, writeFileSync } from "node:fs";

copyFileSync("node_modules/svelte/LICENSE.md", "dist/LICENSE-svelte-MIT");
const sources = ["index.html", "package-lock.json", "vite.config.js", ...readdirSync("src").map(name => "src/" + name),
    "dist/index.html", "dist/app.js", "dist/app.css", "dist/LICENSE-svelte-MIT"].sort();
const lines = sources.map(path => createHash("sha256").update(readFileSync(path)).digest("hex") + "  " + path);
writeFileSync("dist/sources.sha256", lines.join("\n") + "\n");
