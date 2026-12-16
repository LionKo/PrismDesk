import type { Config } from "tailwindcss";

const config: Config = {
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  darkMode: "class",
  theme: {
    extend: {
      colors: {
        canvas: {
          light: "#F6F7F9",
          dark: "#0B0D12",
        },
        rail: {
          light: "#EFF1F5",
          dark: "#0F1218",
        },
        surface: {
          light: "#FFFFFF",
          dark: "#141821",
        },
        brand: {
          50: "#EFF6FF",
          100: "#DBEAFE",
          500: "#3B82F6",
          600: "#2563EB",
          700: "#1D4ED8",
        },
      },
      fontFamily: {
        sans: [
          "Segoe UI Variable Text",
          "Segoe UI Variable Display",
          "Inter",
          "HarmonyOS Sans SC",
          "PingFang SC",
          "Microsoft YaHei UI",
          "Segoe UI",
          "system-ui",
          "-apple-system",
          "sans-serif",
        ],
        mono: [
          "Cascadia Mono",
          "JetBrains Mono",
          "Consolas",
          "ui-monospace",
          "SFMono-Regular",
          "monospace",
        ],
      },
      boxShadow: {
        card: "0 1px 2px rgba(15, 23, 42, 0.035), 0 4px 12px -4px rgba(15, 23, 42, 0.04)",
        "card-hover":
          "0 2px 6px rgba(15, 23, 42, 0.045), 0 12px 28px -10px rgba(15, 23, 42, 0.09)",
        "card-dark":
          "inset 0 1px 0 rgba(255, 255, 255, 0.045), 0 1px 2px rgba(0, 0, 0, 0.35)",
        "card-dark-hover":
          "inset 0 1px 0 rgba(255, 255, 255, 0.075), 0 10px 28px -10px rgba(0, 0, 0, 0.6)",
        popover:
          "0 12px 32px -8px rgba(15, 23, 42, 0.16), 0 2px 8px -2px rgba(15, 23, 42, 0.06)",
        "popover-dark":
          "inset 0 1px 0 rgba(255, 255, 255, 0.06), 0 16px 40px -8px rgba(0, 0, 0, 0.65)",
        modal:
          "0 28px 64px -16px rgba(15, 23, 42, 0.28), 0 4px 18px -4px rgba(15, 23, 42, 0.1)",
        "modal-dark":
          "inset 0 1px 0 rgba(255, 255, 255, 0.06), 0 32px 72px -12px rgba(0, 0, 0, 0.75)",
      },
      keyframes: {
        "pd-fade-in": {
          "0%": { opacity: "0" },
          "100%": { opacity: "1" },
        },
        "pd-modal-in": {
          "0%": { opacity: "0", transform: "translateY(8px) scale(0.98)" },
          "100%": { opacity: "1", transform: "translateY(0) scale(1)" },
        },
        "pd-drawer-in": {
          "0%": { opacity: "0.4", transform: "translateX(24px)" },
          "100%": { opacity: "1", transform: "translateX(0)" },
        },
        "pd-popover-in": {
          "0%": { opacity: "0", transform: "translateY(-4px) scale(0.98)" },
          "100%": { opacity: "1", transform: "translateY(0) scale(1)" },
        },
        "pd-toast-in": {
          "0%": { opacity: "0", transform: "translateY(10px) scale(0.98)" },
          "100%": { opacity: "1", transform: "translateY(0) scale(1)" },
        },
        "pd-view-in": {
          "0%": { opacity: "0", transform: "translateY(4px)" },
          "100%": { opacity: "1", transform: "translateY(0)" },
        },
      },
      animation: {
        "pd-fade-in": "pd-fade-in 150ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
        "pd-modal-in": "pd-modal-in 190ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
        "pd-drawer-in": "pd-drawer-in 220ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
        "pd-popover-in": "pd-popover-in 130ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
        "pd-toast-in": "pd-toast-in 200ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
        "pd-view-in": "pd-view-in 180ms cubic-bezier(0.16, 1, 0.3, 1) forwards",
      },
    },
  },
  plugins: [],
};

export default config;
