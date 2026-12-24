import solid from "vite-plugin-solid";
import { defineConfig } from "vite";
import { guide } from "./guide.mjs";

export default defineConfig({
  plugins: [solid(), guide()],
  // The page says which commit it was built from, when the build knows it.
  envPrefix: ["VITE_", "DRIVE_COMMIT"],
  worker: { format: "es" },
  build: {
    target: "es2022",
    rolldownOptions: { input: ["index.html", "help.html"] },
    // The content security policy allows no data: addresses.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    chunkSizeWarningLimit: 800,
  },
  // The core module lies beside this folder.
  server: { fs: { allow: [".."] } },
});
