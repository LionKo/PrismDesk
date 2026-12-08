import type { Config } from "tailwindcss";

const config: Config = {
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  darkMode: "class",
  theme: {
    extend: {
      colors: {
        canvas: {
          light: "#F6F8FB",
          dark: "#0F1117",
        },
        surface: {
          light: "#FFFFFF",
          dark: "#171A21",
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
          "JetBrains Mono",
          "Cascadia Mono",
          "Consolas",
          "ui-monospace",
          "SFMono-Regular",
          "monospace",
        ],
      },
      boxShadow: {
        card: "0 1px 2px rgba(15, 23, 42, 0.04), 0 4px 14px -4px rgba(15, 23, 42, 0.05)",
        "card-hover":
          "0 2px 6px rgba(15, 23, 42, 0.05), 0 12px 28px -10px rgba(15, 23, 42, 0.11)",
        popover:
          "0 10px 30px -6px rgba(15, 23, 42, 0.14), 0 2px 6px -2px rgba(15, 23, 42, 0.06)",
        modal:
          "0 24px 60px -12px rgba(15, 23, 42, 0.25), 0 4px 16px -4px rgba(15, 23, 42, 0.1)",
      },
    },
  },
  plugins: [],
};

export default config;
