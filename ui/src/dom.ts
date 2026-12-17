const SVG_NS = "http://www.w3.org/2000/svg";

export type ChildNodeSpec = Node | string | number | null | undefined | false;

export interface ElementProps {
  className?: string;
  id?: string;
  text?: string;
  title?: string;
  type?: string;
  value?: string;
  placeholder?: string;
  name?: string;
  role?: string;
  tabIndex?: number;
  disabled?: boolean;
  checked?: boolean;
  readOnly?: boolean;
  maxLength?: number;
  rows?: number;
  min?: string;
  max?: string;
  step?: string;
  ariaLabel?: string;
  ariaLabelledby?: string;
  ariaExpanded?: string;
  ariaHaspopup?: string;
  ariaHidden?: string;
  ariaLive?: string;
  ariaModal?: string;
  focusKey?: string;
  attrs?: Record<string, string>;
  onClick?: (e: MouseEvent) => void;
  onMouseDown?: (e: MouseEvent) => void;
  onChange?: (e: Event) => void;
  onInput?: (e: Event) => void;
  onFocus?: (e: FocusEvent) => void;
  onBlur?: (e: FocusEvent) => void;
  onKeyDown?: (e: KeyboardEvent) => void;
}

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props?: ElementProps | null,
  ...children: ChildNodeSpec[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (props) {
    if (props.className) node.className = props.className;
    if (props.id) node.id = props.id;
    if (props.text !== undefined) node.textContent = props.text;
    if (props.title !== undefined) node.title = props.title;
    if (props.role) node.setAttribute("role", props.role);
    if (props.tabIndex !== undefined) node.tabIndex = props.tabIndex;
    if (props.ariaLabel) node.setAttribute("aria-label", props.ariaLabel);
    if (props.ariaLabelledby) node.setAttribute("aria-labelledby", props.ariaLabelledby);
    if (props.ariaExpanded !== undefined) node.setAttribute("aria-expanded", props.ariaExpanded);
    if (props.ariaHaspopup) node.setAttribute("aria-haspopup", props.ariaHaspopup);
    if (props.ariaHidden !== undefined) node.setAttribute("aria-hidden", props.ariaHidden);
    if (props.ariaLive) node.setAttribute("aria-live", props.ariaLive);
    if (props.ariaModal) node.setAttribute("aria-modal", props.ariaModal);
    if (props.focusKey) node.setAttribute("data-focus-key", props.focusKey);
    if (props.type && "type" in node) (node as HTMLButtonElement | HTMLInputElement).type = props.type;
    if (props.value !== undefined && "value" in node) (node as HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement).value = props.value;
    if (props.placeholder !== undefined && "placeholder" in node) (node as HTMLInputElement | HTMLTextAreaElement).placeholder = props.placeholder;
    if (props.name !== undefined && "name" in node) (node as HTMLInputElement | HTMLSelectElement).name = props.name;
    if (props.disabled !== undefined && "disabled" in node) (node as HTMLButtonElement | HTMLInputElement | HTMLSelectElement).disabled = props.disabled;
    if (props.checked !== undefined && "checked" in node) (node as HTMLInputElement).checked = props.checked;
    if (props.readOnly !== undefined && "readOnly" in node) (node as HTMLInputElement | HTMLTextAreaElement).readOnly = props.readOnly;
    if (props.maxLength !== undefined && "maxLength" in node) (node as HTMLInputElement | HTMLTextAreaElement).maxLength = props.maxLength;
    if (props.rows !== undefined && "rows" in node) (node as HTMLTextAreaElement).rows = props.rows;
    if (props.min !== undefined && "min" in node) (node as HTMLInputElement).min = props.min;
    if (props.max !== undefined && "max" in node) (node as HTMLInputElement).max = props.max;
    if (props.step !== undefined && "step" in node) (node as HTMLInputElement).step = props.step;
    if (props.attrs) {
      for (const [k, v] of Object.entries(props.attrs)) {
        node.setAttribute(k, v);
      }
    }
    const target = node as HTMLElement;
    if (props.onClick) target.addEventListener("click", props.onClick);
    if (props.onMouseDown) target.addEventListener("mousedown", props.onMouseDown);
    if (props.onChange) target.addEventListener("change", props.onChange);
    if (props.onInput) target.addEventListener("input", props.onInput);
    if (props.onFocus) target.addEventListener("focus", props.onFocus);
    if (props.onBlur) target.addEventListener("blur", props.onBlur);
    if (props.onKeyDown) target.addEventListener("keydown", props.onKeyDown);
  }
  appendChildren(node, children);
  return node;
}

export function appendChildren(parent: Node, children: ChildNodeSpec[]): void {
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    if (typeof child === "string" || typeof child === "number") {
      parent.appendChild(document.createTextNode(String(child)));
    } else {
      parent.appendChild(child);
    }
  }
}

export function clearChildren(node: Node): void {
  while (node.firstChild) {
    node.removeChild(node.firstChild);
  }
}

function svgEl(tag: string, attrs: Record<string, string>): SVGElement {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    node.setAttribute(k, v);
  }
  return node;
}

/**
 * Verdict indicator: distinct by BOTH shape and color (contract 7.2 & 8).
 */
export function verdictDot(verdict: string | null): SVGElement {
  const svg = svgEl("svg", {
    viewBox: "0 0 12 12",
    width: "10",
    height: "10",
    class: `verdict-dot verdict-${verdict ?? "none"}`,
    "aria-hidden": "true",
  });
  switch (verdict) {
    case "on_track":
      // Solid circle
      svg.appendChild(svgEl("circle", { cx: "6", cy: "6", r: "4.5", fill: "currentColor" }));
      break;
    case "maybe_off":
      // Solid diamond (distinct shape + warning color)
      svg.appendChild(svgEl("polygon", { points: "6,1 11,6 6,11 1,6", fill: "currentColor" }));
      break;
    case "off_goal":
      // Solid rounded square (distinct shape + danger color)
      svg.appendChild(svgEl("rect", { x: "1.5", y: "1.5", width: "9", height: "9", rx: "2", fill: "currentColor" }));
      break;
    case "looping":
      // Hollow ring (warning color)
      svg.appendChild(
        svgEl("circle", { cx: "6", cy: "6", r: "4", fill: "none", stroke: "currentColor", "stroke-width": "2" }),
      );
      break;
    default:
      // Hollow muted circle
      svg.appendChild(
        svgEl("circle", { cx: "6", cy: "6", r: "4", fill: "none", stroke: "currentColor", "stroke-width": "1.5" }),
      );
      break;
  }
  return svg;
}

/**
 * Acceptance / progress status glyph with accessible label and hover title (7.4 & 7.5).
 */
export function statusGlyph(status: "unmet" | "claimed" | "evidenced" | "met" | "accepted", label: string): HTMLElement {
  const wrap = el("span", {
    className: `status-glyph glyph-${status}`,
    title: label,
    ariaLabel: label,
    role: "img",
  });
  const svg = svgEl("svg", {
    viewBox: "0 0 14 14",
    width: "13",
    height: "13",
    "aria-hidden": "true",
  });

  if (status === "met" || status === "accepted") {
    svg.appendChild(
      svgEl("path", {
        d: "M2.5 7.3L5.6 10.4L11.5 3.6",
        fill: "none",
        stroke: "currentColor",
        "stroke-width": "1.8",
        "stroke-linecap": "round",
        "stroke-linejoin": "round",
      }),
    );
  } else if (status === "evidenced") {
    svg.appendChild(
      svgEl("circle", { cx: "7", cy: "7", r: "5.2", fill: "none", stroke: "currentColor", "stroke-width": "1.4" }),
    );
    svg.appendChild(svgEl("path", { d: "M7 1.8 A5.2 5.2 0 0 1 7 12.2 Z", fill: "currentColor" }));
  } else if (status === "claimed") {
    svg.appendChild(
      svgEl("circle", { cx: "7", cy: "7", r: "5.2", fill: "none", stroke: "currentColor", "stroke-width": "1.4" }),
    );
    svg.appendChild(svgEl("path", { d: "M7 7 L7 1.8 A5.2 5.2 0 0 1 12.2 7 Z", fill: "currentColor" }));
  } else {
    svg.appendChild(
      svgEl("circle", { cx: "7", cy: "7", r: "5.2", fill: "none", stroke: "currentColor", "stroke-width": "1.4" }),
    );
  }
  wrap.appendChild(svg);
  return wrap;
}

export function diagDot(level: "ok" | "error" | "unknown", label: string): HTMLElement {
  const wrap = el("span", {
    className: `diag-dot diag-${level}`,
    title: label,
    ariaLabel: label,
    role: "img",
  });
  const svg = svgEl("svg", { viewBox: "0 0 12 12", width: "10", height: "10", "aria-hidden": "true" });
  if (level === "ok") {
    svg.appendChild(svgEl("circle", { cx: "6", cy: "6", r: "4.5", fill: "currentColor" }));
  } else if (level === "error") {
    svg.appendChild(svgEl("rect", { x: "1.8", y: "1.8", width: "8.4", height: "8.4", rx: "1.8", fill: "currentColor" }));
  } else {
    svg.appendChild(
      svgEl("circle", { cx: "6", cy: "6", r: "4", fill: "none", stroke: "currentColor", "stroke-width": "1.6" }),
    );
  }
  wrap.appendChild(svg);
  return wrap;
}

export function spinnerEl(): HTMLElement {
  return el("span", { className: "spinner", ariaHidden: "true" });
}

export function setButtonBusy(btn: HTMLButtonElement, busy: boolean): void {
  btn.disabled = busy;
  const existing = btn.querySelector(":scope > .spinner");
  if (busy) {
    btn.classList.add("is-busy");
    if (!existing) {
      btn.insertBefore(spinnerEl(), btn.firstChild);
    }
  } else {
    btn.classList.remove("is-busy");
    if (existing) existing.remove();
  }
}

export function applyButtonLockState(btn: HTMLButtonElement, locked: boolean, showSpinner: boolean): void {
  if (locked) {
    btn.disabled = true;
  }
  const existing = btn.querySelector(":scope > .spinner");
  if (showSpinner) {
    btn.classList.add("is-busy");
    if (!existing) {
      btn.insertBefore(spinnerEl(), btn.firstChild);
    }
  } else {
    btn.classList.remove("is-busy");
    if (existing) existing.remove();
  }
}

export interface ConfirmModalOptions {
  message: string;
  confirmLabel: string;
  cancelLabel?: string;
  danger?: boolean;
  checkboxLabel?: string;
  checkboxDefault?: boolean;
  triggerEl?: HTMLElement | null;
  returnFocusKey?: string | null;
  fallbackFocusKey?: string | null;
}

export interface ConfirmModalResult {
  confirmed: boolean;
  checked: boolean;
}

export function computeModalTop(
  triggerTop: number | null,
  dialogHeight: number,
  pageHeight: number,
  margin = 12,
): { top: number; requiredPageHeight: number } {
  const requiredPageHeight = Math.max(pageHeight, dialogHeight + margin * 2);
  const maxTop = Math.max(margin, requiredPageHeight - dialogHeight - margin);
  const desired = triggerTop !== null && Number.isFinite(triggerTop) ? triggerTop : margin;
  const top = Math.max(margin, Math.min(desired, maxTop));
  return { top, requiredPageHeight };
}

let modalSeq = 0;

/**
 * Custom accessible confirmation dialog (replaces window.confirm which is disallowed in sandbox).
 * Positions near the triggering control inside full-document backdrop, expands short pages so the
 * host iframe grows to fit, traps Tab, focuses Cancel by default, and returns focus cleanly (#18, #19, #20).
 */
export function showConfirmModal(opts: ConfirmModalOptions): Promise<ConfirmModalResult> {
  return new Promise((resolve) => {
    const activeEl = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const triggerEl = opts.triggerEl ?? activeEl;
    const returnKey = opts.returnFocusKey ?? triggerEl?.getAttribute("data-focus-key") ?? activeEl?.getAttribute("data-focus-key") ?? null;
    const fallbackKey = opts.fallbackFocusKey ?? null;
    const prevBodyMinHeight = document.body.style.minHeight;
    let checkboxInput: HTMLInputElement | null = null;

    const triggerTop =
      triggerEl && triggerEl.isConnected
        ? triggerEl.getBoundingClientRect().top + (window.scrollY || document.documentElement.scrollTop || 0)
        : null;

    const restoreTriggerFocus = (): void => {
      if (triggerEl && triggerEl.isConnected && !triggerEl.hasAttribute("disabled")) {
        triggerEl.focus({ preventScroll: true });
        return;
      }
      if (returnKey) {
        const byKey = document.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(returnKey)}"]`);
        if (byKey && !byKey.hasAttribute("disabled")) {
          byKey.focus({ preventScroll: true });
          return;
        }
      }
      if (fallbackKey) {
        const byFallback = document.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(fallbackKey)}"]`);
        if (byFallback && !byFallback.hasAttribute("disabled")) {
          byFallback.focus({ preventScroll: true });
          return;
        }
      }
    };

    const close = (confirmed: boolean): void => {
      document.removeEventListener("keydown", onKeyDown, true);
      backdrop.remove();
      document.body.style.minHeight = prevBodyMinHeight;
      restoreTriggerFocus();
      resolve({ confirmed, checked: checkboxInput ? checkboxInput.checked : false });
    };

    const msgId = `collab-modal-msg-${++modalSeq}`;

    const confirmBtn = el("button", {
      type: "button",
      className: opts.danger ? "btn btn-danger" : "btn btn-primary",
      text: opts.confirmLabel,
      onClick: () => close(true),
    });
    const cancelBtn = el("button", {
      type: "button",
      className: "btn",
      text: opts.cancelLabel ?? "取消",
      onClick: () => close(false),
    });

    const dialog = el(
      "div",
      {
        className: "modal-dialog",
        role: "dialog",
        ariaModal: "true",
        ariaLabelledby: msgId,
      },
      el("p", { id: msgId, className: "modal-message", text: opts.message }),
    );

    if (opts.checkboxLabel) {
      checkboxInput = el("input", { type: "checkbox", checked: Boolean(opts.checkboxDefault) });
      dialog.appendChild(
        el("label", { className: "checkbox-row modal-checkbox" }, checkboxInput, el("span", { text: opts.checkboxLabel })),
      );
    }

    dialog.appendChild(el("div", { className: "modal-actions" }, confirmBtn, cancelBtn));

    const backdrop = el(
      "div",
      {
        className: "modal-backdrop",
        onClick: (e) => {
          if (e.target === backdrop) close(false);
        },
      },
      dialog,
    );

    const getFocusables = (): HTMLElement[] =>
      Array.from(dialog.querySelectorAll<HTMLElement>("button, input, [tabindex]:not([tabindex='-1'])")).filter(
        (n) => !n.hasAttribute("disabled"),
      );

    const onKeyDown = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close(false);
        return;
      }
      if (e.key === "Tab") {
        const items = getFocusables();
        if (items.length === 0) return;
        const idx = items.indexOf(document.activeElement as HTMLElement);
        e.preventDefault();
        const nextIdx = e.shiftKey
          ? (idx <= 0 ? items.length - 1 : idx - 1)
          : (idx < 0 || idx >= items.length - 1 ? 0 : idx + 1);
        items[nextIdx].focus();
      }
    };

    // Measure page height before attaching the backdrop so the modal never skews initial measurement (#18).
    const pageHeight = Math.max(
      document.documentElement.scrollHeight,
      document.body.scrollHeight,
      window.innerHeight || 0,
    );

    document.addEventListener("keydown", onKeyDown, true);
    document.body.appendChild(backdrop);

    // Position near triggering control and stretch page height if dialog is taller than page (#18).
    const dialogHeight = Math.ceil(dialog.getBoundingClientRect().height || 180);
    const { top, requiredPageHeight } = computeModalTop(triggerTop, dialogHeight, pageHeight, 12);
    if (requiredPageHeight > pageHeight) {
      document.body.style.minHeight = `${requiredPageHeight}px`;
    }
    backdrop.style.height = `${requiredPageHeight}px`;
    dialog.style.top = `${top}px`;

    dialog.scrollIntoView({ block: "nearest" });
    cancelBtn.focus({ preventScroll: true });
  });
}

export function scheduleClampCheck(textEl: HTMLElement, toggleBtn: HTMLButtonElement, isExpanded: boolean): void {
  if (isExpanded) {
    textEl.classList.remove("line-clamp-3");
    toggleBtn.hidden = false;
    toggleBtn.textContent = "收起";
    return;
  }
  textEl.classList.add("line-clamp-3");
  toggleBtn.textContent = "展开";
  toggleBtn.hidden = true;
  if (typeof requestAnimationFrame === "function") {
    requestAnimationFrame(() => {
      if (!textEl.isConnected || !toggleBtn.isConnected) return;
      const overflowing = textEl.scrollHeight > textEl.clientHeight + 2;
      toggleBtn.hidden = !overflowing;
    });
  }
}

export interface SavedFocus {
  key: string;
  selStart: number | null;
  selEnd: number | null;
}

export function captureFocus(container: HTMLElement): SavedFocus | null {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || !container.contains(active)) return null;
  const key = active.getAttribute("data-focus-key");
  if (!key) return null;
  const isText = active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement;
  return {
    key,
    selStart: isText ? active.selectionStart : null,
    selEnd: isText ? active.selectionEnd : null,
  };
}

export function restoreFocus(
  container: HTMLElement,
  saved: SavedFocus | null,
  withProgrammaticFocus?: (fn: () => void) => void,
): void {
  if (!saved) return;
  const target = container.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(saved.key)}"]`);
  if (!target) return;
  const doFocus = (): void => {
    target.focus({ preventScroll: true });
    if (
      (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) &&
      saved.selStart !== null &&
      saved.selEnd !== null
    ) {
      try {
        target.setSelectionRange(saved.selStart, saved.selEnd);
      } catch {
        // Non-selectable input types ignore setSelectionRange.
      }
    }
  };
  if (withProgrammaticFocus) {
    withProgrammaticFocus(doFocus);
  } else {
    doFocus();
  }
}

export async function copyPlainText(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fallback below.
    }
  }
  if (typeof document !== "undefined" && typeof document.execCommand === "function") {
    try {
      const ta = el("textarea", {
        className: "sr-only",
        value: text,
        readOnly: true,
      });
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand("copy");
      ta.remove();
      if (ok) return true;
    } catch {
      // Fall through to manual copy UI.
    }
  }
  return false;
}
