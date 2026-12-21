import { defineConfig } from "vitest/config";

// Its own config, so the app's (jsdom, its setup file) doesn't apply here.
export default defineConfig({
  test: {
    environment: "node",
    include: ["test/**/*.test.ts"],
  },
});
