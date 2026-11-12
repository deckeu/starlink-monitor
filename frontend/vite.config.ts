import { defineConfig, normalizePath } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { fileURLToPath } from "node:url";
import { viteStaticCopy } from "vite-plugin-static-copy";

// CesiumJS loads workers, assets and widgets at runtime from CESIUM_BASE_URL (/cesium/)
const cesium = "node_modules/cesium/Build/Cesium";

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  root: fileURLToPath(new URL(".", import.meta.url)),
  plugins: [
    svelte(),
    viteStaticCopy({
      targets: ["Workers", "ThirdParty", "Assets", "Widgets"].map((d) => ({
        // forward slashes: the copy plugin's glob matcher finds nothing with Windows backslashes
        src: normalizePath(fileURLToPath(new URL(`../${cesium}/${d}`, import.meta.url))), dest: "cesium",
        rename: { stripBase: 4 },                     // drop node_modules/cesium/Build/Cesium/
      })),
    }),
  ],
  define: { CESIUM_BASE_URL: JSON.stringify("/cesium/") },
  clearScreen: false,
  build: { outDir: "dist", emptyOutDir: true, target: "es2022", chunkSizeWarningLimit: 1500 },
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    watch: { ignored: ["**/src-tauri/**", "**/backend/**"] },
  },
});
