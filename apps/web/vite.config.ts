import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";

export default defineConfig({
  root: fileURLToPath(new URL(".", import.meta.url)),
  plugins: [react()],
  resolve: { alias: { "@core": fileURLToPath(new URL("../../packages/core/src", import.meta.url)) } },
  server: { port: 7318, proxy: { "/api": "http://127.0.0.1:7317" } },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: "vendor-react",
              test: /[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/,
              priority: 30,
            },
            {
              name: "i18n-categories",
              test: /[\\/]apps[\\/]web[\\/]src[\\/]i18n[\\/]categories\.ts$/,
              priority: 25,
            },
            {
              name: "i18n-zh",
              test: /[\\/]apps[\\/]web[\\/]src[\\/]i18n[\\/]locales[\\/]zh-CN\.ts$/,
              priority: 25,
            },
            {
              name: "i18n-en",
              test: /[\\/]apps[\\/]web[\\/]src[\\/]i18n[\\/]locales[\\/]en-US\.ts$/,
              priority: 25,
            },
            {
              name: "i18n-ja",
              test: /[\\/]apps[\\/]web[\\/]src[\\/]i18n[\\/]locales[\\/]ja-JP\.ts$/,
              priority: 25,
            },
            {
              name: "i18n-modules",
              test: /[\\/]apps[\\/]web[\\/]src[\\/]i18n[\\/]modules[\\/]/,
              priority: 20,
            },
            {
              name: "core-pkg",
              test: /[\\/]packages[\\/]core[\\/]src[\\/]/,
              priority: 15,
            },
          ],
        },
      },
    },
  },
});
