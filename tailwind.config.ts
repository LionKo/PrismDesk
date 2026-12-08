import type { Config } from "tailwindcss";

const config: Config = {
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  darkMode: "class",
  theme: {
    extend: {
      colors: {
        obsidian: {
          canvas: "#0B0E14",
          surface: "#111622",
          elevated: "#161C2B",
          border: "rgba(255, 255, 255, 0.08)",
        },
        prism: {
          cyan: "#22D3EE",
          cyanDim: "#0891B2",
          emerald: "#10B981",
          amber: "#F59E0B",
          rose: "#F43F5E",
        },
      },
      fontFamily: {
        sans: [
          "Inter",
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
        glass:
          "0 1px 0 0 rgba(255, 255, 255, 0.06) inset, 0 12px 32px -12px rgba(0, 0, 0, 0.65)",
        "cyan-glow": "0 0 0 1px rgba(34, 211, 238, 0.35), 0 0 24px -6px rgba(34, 211, 238, 0.35)",
      },
      backgroundImage: {
        "obsidian-radial":
          "radial-gradient(ellipse 80% 50% at 50% -15%, rgba(34, 211, 238, 0.10), transparent 70%)",
      },
    },
  },
  plugins: [],
};

export default config;
