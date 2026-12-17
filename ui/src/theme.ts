import type { HostContext } from "./types";

const appliedVars = new Set<string>();

function resolveTheme(ctx: HostContext): "light" | "dark" {
  if (ctx.theme === "dark") return "dark";
  if (ctx.theme === "light") return "light";
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  return "light";
}

function isSafeCssValue(val: string): boolean {
  // Reject url() and control characters to uphold CSP and prevent CSS injection.
  return !/url\s*\(|expression\s*\(|;|[\r\n]/i.test(val);
}

export function applyHostContext(ctx: HostContext): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  const theme = resolveTheme(ctx);
  root.setAttribute("data-theme", theme);
  root.style.colorScheme = theme;

  const incoming = ctx.styles?.variables ?? {};
  const nextKeys = new Set<string>();
  for (const [key, value] of Object.entries(incoming)) {
    if (!key.startsWith("--") || typeof value !== "string") continue;
    if (!isSafeCssValue(value)) continue;
    root.style.setProperty(key, value);
    nextKeys.add(key);
    appliedVars.add(key);
  }
  for (const oldKey of appliedVars) {
    if (!nextKeys.has(oldKey)) {
      root.style.removeProperty(oldKey);
      appliedVars.delete(oldKey);
    }
  }

  const insets = ctx.safeAreaInsets;
  const px = (n: number | undefined): string =>
    typeof n === "number" && Number.isFinite(n) && n > 0 ? `${Math.round(n)}px` : "0px";
  root.style.setProperty("--safe-top", px(insets?.top));
  root.style.setProperty("--safe-right", px(insets?.right));
  root.style.setProperty("--safe-bottom", px(insets?.bottom));
  root.style.setProperty("--safe-left", px(insets?.left));
}

export function bindSystemThemeFallback(getContext: () => HostContext): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => {};
  }
  const mq = window.matchMedia("(prefers-color-scheme: dark)");
  const onChange = (): void => {
    const ctx = getContext();
    if (ctx.theme !== "light" && ctx.theme !== "dark") {
      applyHostContext(ctx);
    }
  };
  mq.addEventListener("change", onChange);
  return () => mq.removeEventListener("change", onChange);
}
