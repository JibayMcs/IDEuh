import { defineConfig } from "vitest/config";
import solid from "vite-plugin-solid";

// Tests de la logique de l'interface (src/**/*.test.ts, .test.tsx), sans Tauri : voir src/test/setup.ts.
export default defineConfig({
  plugins: [solid()],
  test: {
    environment: "happy-dom",
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
