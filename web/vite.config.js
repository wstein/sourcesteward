import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

// Fixed names: `stw serve` embeds exactly these three files.
export default defineConfig({
    plugins: [svelte()],
    build: {
        modulePreload: false,
        cssCodeSplit: false,
        rollupOptions: { output: { entryFileNames: "app.js", assetFileNames: "app[extname]" } },
    },
});
