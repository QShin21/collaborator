import { Bridge } from "../bridge";
import { clearChildren, el } from "../dom";
import { applyHostContext, bindSystemThemeFallback } from "../theme";
import { HomeView } from "./view";

function mountFatalError(root: HTMLElement, onReload: () => void): void {
  clearChildren(root);
  root.appendChild(
    el(
      "div",
      { className: "empty-state-block" },
      el("p", { className: "empty-state-text", text: "面板出了点问题。" }),
      el("button", { type: "button", className: "btn btn-primary", text: "重新加载", onClick: onReload }),
    ),
  );
}

function boot(): void {
  const root = document.getElementById("app") ?? document.body;
  const bridge = new Bridge({
    appName: "collaborator-home",
    appVersion: __APP_VERSION__,
  });

  applyHostContext(bridge.getContext());
  const unbindTheme = bindSystemThemeFallback(() => bridge.getContext());
  bridge.onHostContextChanged((ctx) => applyHostContext(ctx));
  bridge.observeResize(document.documentElement);

  let view: HomeView | null = null;

  const startView = (): void => {
    if (view) view.destroy();
    view = new HomeView({
      container: root,
      bridge,
      standalone: true,
    });
    void view.start();
  };

  const handleFatal = (err: unknown): void => {
    console.error("Collaborator home error:", err);
    mountFatalError(root, () => {
      if (view) {
        void view.controller.loadHomeOverview();
      } else {
        startView();
      }
    });
  };

  window.addEventListener("error", (event) => {
    handleFatal(event.error ?? event.message);
  });
  window.addEventListener("unhandledrejection", (event) => {
    handleFatal(event.reason);
  });

  bridge.onTeardown(() => {
    unbindTheme();
    if (view) view.destroy();
  });

  startView();
}

boot();
