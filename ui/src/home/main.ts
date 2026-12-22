import { Bridge } from "../bridge";
import { showFatal } from "../dom";
import { applyHostContext, bindSystemThemeFallback } from "../theme";
import { HomeView } from "./view";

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
    showFatal(root, () => {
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
