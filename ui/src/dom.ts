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

export function svgEl(tag: string, attrs: Record<string, string>, ...children: SVGElement[]): SVGElement {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    node.setAttribute(k, v);
  }
  for (const child of children) node.appendChild(child);
  return node;
}

export const stroked = { fill: "none", stroke: "currentColor", "stroke-linecap": "round", "stroke-linejoin": "round" };

/**
 * A verdict as a mark: a short stretch of the course that the panel draws at its top. The dashed
 * line leads to the goal. The solid one stays on it, leaves it, leaves it further, or goes round in
 * a circle, so that each verdict has a shape of its own as well as a color.
 */
export function verdictMark(verdict: string | null): SVGElement {
  const mark = (...shapes: SVGElement[]): SVGElement =>
    svgEl(
      "svg",
      { viewBox: "0 0 26 16", class: `verdict-mark verdict-${verdict ?? "none"}`, "aria-hidden": "true" },
      ...shapes,
    );
  const goal = (y: number): SVGElement =>
    svgEl("path", { ...stroked, class: "goal-line", d: `M1 ${y}H25`, "stroke-width": "1", "stroke-dasharray": "3 2.5" });
  const way = (d: string): SVGElement => svgEl("path", { ...stroked, d, "stroke-width": "2" });
  const ship = (cx: number, cy: number): SVGElement =>
    svgEl("circle", { cx: String(cx), cy: String(cy), r: "3.5", fill: "currentColor" });
  switch (verdict) {
    case "on_track":
      return mark(way("M1 8H25"), ship(17, 8));
    case "maybe_off":
      return mark(goal(4), way("M1 4C9 4 9 11 18 11"), ship(19, 11));
    case "off_goal":
      return mark(goal(2.5), way("M1 2.5C10 2.5 9 12.5 20 12.5"), ship(21, 12.5));
    case "looping":
      return mark(goal(3), way("M1 3H13C21 3 21 14 14.5 14S8.5 6.5 13 3.5"), ship(13, 3.5));
    default:
      return mark(goal(8));
  }
}

export type WorkStatus = "unmet" | "claimed" | "evidenced" | "met" | "accepted";

/** How far something has come: empty, a quarter, half, done. The words for it stand in the title. */
export function statusGlyph(status: WorkStatus, label: string): HTMLElement {
  const ring = (): SVGElement => svgEl("circle", { cx: "8", cy: "8", r: "6.2", "stroke-width": "1.6", ...stroked });
  const shapes: Record<WorkStatus, SVGElement[]> = {
    unmet: [ring()],
    claimed: [ring(), svgEl("path", { d: "M8 8V1.8A6.2 6.2 0 0 1 14.2 8Z", fill: "currentColor" })],
    evidenced: [ring(), svgEl("path", { d: "M8 1.8a6.2 6.2 0 0 1 0 12.4Z", fill: "currentColor" })],
    met: [],
    accepted: [],
  };
  const done = [
    svgEl("circle", { cx: "8", cy: "8", r: "7", fill: "currentColor" }),
    svgEl("path", { class: "glyph-tick", d: "M4.9 8.3 7.1 10.5 11.2 5.8", "stroke-width": "1.8", ...stroked }),
  ];
  return el(
    "span",
    { className: `status-glyph glyph-${status}`, title: label, ariaLabel: label, role: "img" },
    svgEl("svg", { viewBox: "0 0 16 16", "aria-hidden": "true" }, ...(status === "met" || status === "accepted" ? done : shapes[status])),
  );
}

/**
 * A reviewer's mark: the first letter of the name, in the ink and the shape of its seat. No
 * product's own logo is used. The name itself is always written next to it or said by it.
 */
export function seatMark(who: { seat: number; name: string }): HTMLElement {
  // A reviewer nobody has named yet is called after its seat; there the number says more.
  const initial = who.name.startsWith("监督方") ? String(who.seat) : (Array.from(who.name.trim())[0] ?? String(who.seat));
  return el("span", {
    className: `seat-mark ${who.seat === 2 ? "seat-2" : "seat-1"}`,
    text: initial.toUpperCase(),
    ariaHidden: "true",
  });
}

/** What went wrong with the thing it stands under. */
export function fieldError(text: string | null | undefined): HTMLElement | null {
  return text ? el("div", { className: "field-error", text }) : null;
}

/** All there is to show once the page itself has failed. */
export function showFatal(root: HTMLElement, onReload: () => void): void {
  clearChildren(root);
  root.appendChild(
    el(
      "div",
      { className: "standalone" },
      el("h1", { className: "verdict", text: "面板出了点问题" }),
      el(
        "div",
        { className: "action-row" },
        el("button", { type: "button", className: "btn btn-primary", text: "重新加载", onClick: onReload }),
      ),
    ),
  );
}

export function diagDot(level: "ok" | "todo" | "error" | "unknown", label: string): HTMLElement {
  const wrap = el("span", {
    className: `diag-dot diag-${level}`,
    title: label,
    ariaLabel: label,
    role: "img",
  });
  const svg = svgEl("svg", { viewBox: "0 0 18 18", "aria-hidden": "true" });
  if (level === "ok") {
    svg.appendChild(svgEl("path", { ...stroked, d: "M4 9.5 7.5 13 14 5.5", "stroke-width": "2" }));
  } else if (level === "error" || level === "todo") {
    svg.appendChild(svgEl("path", { ...stroked, d: "M9 2 16.5 15.5H1.5Z", fill: "currentColor", "stroke-width": "1.5" }));
    svg.appendChild(svgEl("path", { ...stroked, class: "diag-bang", d: "M9 6.5v4M9 13.100v.1", "stroke-width": "1.9" }));
  } else {
    svg.appendChild(svgEl("circle", { ...stroked, cx: "9", cy: "9", r: "5", "stroke-width": "1.6", "stroke-dasharray": "2.6 2.6" }));
  }
  wrap.appendChild(svg);
  return wrap;
}

export function spinnerEl(): HTMLElement {
  return el("span", { className: "spinner", ariaHidden: "true" });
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
        el("label", { className: "check-row modal-checkbox" }, checkboxInput, el("span", { text: opts.checkboxLabel })),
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

const clampToggles = new WeakMap<HTMLElement, HTMLButtonElement>();

/** Cut a text after three lines unless it was opened. `measureClamps` shows the button where that cut anything. */
export function clampText(textEl: HTMLElement, toggleBtn: HTMLButtonElement, isExpanded: boolean): void {
  toggleBtn.textContent = isExpanded ? "收起" : "展开";
  toggleBtn.hidden = !isExpanded;
  if (isExpanded) return;
  textEl.classList.add("line-clamp-3");
  clampToggles.set(textEl, toggleBtn);
}

/**
 * Only a text that is laid out can be measured. Done as part of the render, and not a frame later,
 * so that nothing below jumps and the focus can return to the button.
 */
export function measureClamps(container: HTMLElement): void {
  for (const textEl of container.querySelectorAll<HTMLElement>(".line-clamp-3")) {
    const toggleBtn = clampToggles.get(textEl);
    if (toggleBtn) toggleBtn.hidden = textEl.scrollHeight <= textEl.clientHeight + 2;
  }
}

interface SavedFocus {
  key: string;
  selStart: number | null;
  selEnd: number | null;
}

function captureFocus(container: HTMLElement): SavedFocus | null {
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

/** False when there is nothing by that key, or nothing that can take the focus now. */
function restoreFocus(container: HTMLElement, saved: SavedFocus): boolean {
  const target = container.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(saved.key)}"]`);
  if (!target) return false;
  target.focus({ preventScroll: true });
  if (document.activeElement !== target) return false;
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
  return true;
}

/**
 * Keeps the focus where the reader left it although a render replaces every element. The button
 * just pressed is locked until its work is done, and then often gone: the focus waits for it, and
 * goes to what tells the outcome if it does not come back.
 */
export class FocusKeeper {
  private wanted: SavedFocus | null = null;

  constructor(
    private readonly container: HTMLElement,
    private readonly insteadOf: (key: string) => string | null = () => null,
  ) {}

  /** Before the old elements go. */
  capture(): void {
    const active = document.activeElement;
    // With the focus nowhere, what an earlier render was waiting for still counts.
    if (active && active !== document.body) this.wanted = captureFocus(this.container);
    // Unless the reader went on to the chat meanwhile: pulling them back would swallow what they type.
    else if (!document.hasFocus()) this.wanted = null;
  }

  /** After the new ones are there. `busy` while an action is still at work. */
  restore(busy: boolean): void {
    const saved = this.wanted;
    if (!saved) return;
    if (!restoreFocus(this.container, saved)) {
      if (busy) return;
      const key = this.insteadOf(saved.key);
      if (key) restoreFocus(this.container, { key, selStart: null, selEnd: null });
    }
    this.wanted = null;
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
