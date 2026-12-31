// Records which sources the committed build in dist/ came from. A Rust test compares this without Node.
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";

const sources = ["index.html", "package-lock.json", "vite.config.js", ...readdirSync("src").map(name => "src/" + name)].sort();
const lines = sources.map(path => createHash("sha256").update(readFileSync(path)).digest("hex") + "  " + path);
writeFileSync("dist/sources.sha256", lines.join("\n") + "\n");
