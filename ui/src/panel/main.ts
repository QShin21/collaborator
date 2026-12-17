import { Bridge } from "../bridge";
import { clearChildren, el } from "../dom";
import { applyHostContext, bindSystemThemeFallback } from "../theme";
import { PanelController } from "./controller";
import { PanelRenderer } from "./render";

function mountFatal(root: HTMLElement, onReload: () => void): void {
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
    appName: "collaborator-panel",
    appVersion: __APP_VERSION__,
  });

  applyHostContext(bridge.getContext());
  const unbindTheme = bindSystemThemeFallback(() => bridge.getContext());
  bridge.observeResize(document.documentElement);

  let renderer: PanelRenderer | null = null;
  let controller: PanelController | null = null;

  const startPanel = (): void => {
    if (renderer) renderer.destroy();
    if (controller) controller.stop();
    controller = new PanelController({
      bridge,
      onChange: (state) => {
        try {
          renderer?.update(state);
        } catch (err) {
          handleFatal(err);
        }
      },
    });
    renderer = new PanelRenderer(root, controller);
    void controller.start();
  };

  const handleFatal = (err: unknown): void => {
    console.error("Collaborator panel error:", err);
    if (renderer) {
      renderer.destroy();
      renderer = null;
    }
    if (controller) {
      controller.stop();
    }
    mountFatal(root, () => startPanel());
  };

  bridge.onHostContextChanged((ctx) => {
    applyHostContext(ctx);
    renderer?.rerender();
  });

  window.addEventListener("error", (event) => {
    handleFatal(event.error ?? event.message);
  });
  window.addEventListener("unhandledrejection", (event) => {
    handleFatal(event.reason);
  });

  bridge.onTeardown(() => {
    unbindTheme();
    renderer?.destroy();
    controller?.stop();
  });

  startPanel();
}

boot();
