import { el, seatMark, type ChildNodeSpec } from "../dom";
import type { SeatRef, SeatTextVM } from "./viewmodel";

/** Pieces of a sentence or a list that several parts of the panel are made of. */

/** What one reviewer said: the mark and the name, then the words, on one hanging indent. */
export function seatLine(who: SeatRef, ...body: ChildNodeSpec[]): HTMLElement {
  return el(
    "div",
    { className: "seat-line" },
    seatMark(who),
    el("div", { className: "seat-line-body" }, el("span", { className: "seat-name", text: who.name }), ...body),
  );
}

export function seatText(who: SeatTextVM): HTMLElement {
  return seatLine(who, el("div", { className: "seat-line-text", text: who.text }));
}

/** For what was said of a goal that has since been changed. */
export function staleTag(isStale: boolean): HTMLElement | null {
  return isStale ? el("span", { className: "tag", text: "基于之前的目标" }) : null;
}

/** GPT's own position, set out like the reviewers' but in no reviewer's ink. */
export function gptLine(text: string): HTMLElement {
  return el(
    "div",
    { className: "seat-line" },
    el("span", { className: "seat-mark seat-gpt", ariaHidden: "true" }),
    el(
      "div",
      { className: "seat-line-body" },
      el("span", { className: "seat-name", text: "GPT" }),
      el("div", { className: "seat-line-text", text }),
    ),
  );
}

/** Labelled facts under a statement: the label in its own column, so that a wrapped line stays clear of it. */
export function facts(...pairs: Array<[label: string, text: string]>): HTMLElement | null {
  const present = pairs.filter(([, text]) => text.length > 0);
  if (present.length === 0) return null;
  return el(
    "dl",
    { className: "facts" },
    ...present.flatMap(([label, text]) => [el("dt", { text: label }), el("dd", { text })]),
  );
}

export function bullets(items: string[], className = "bullet-list"): HTMLElement {
  return el("ul", { className }, ...items.map((text) => el("li", { text })));
}

/** A small heading and what belongs to it; nothing at all when there is nothing to show. */
export function block(heading: string, ...body: ChildNodeSpec[]): HTMLElement | null {
  const present = body.filter(Boolean);
  if (present.length === 0) return null;
  return el("div", { className: "block" }, el("h4", { className: "block-title", text: heading }), ...present);
}

export function listBlock(heading: string, items: string[]): HTMLElement | null {
  return items.length > 0 ? block(heading, bullets(items)) : null;
}

/** A disclosure that remembers across re-renders whether the reader opened it. */
export function remembered(
  openKeys: Set<string>,
  key: string,
  summary: { className?: string; focusKey: string; children: ChildNodeSpec[] },
  ...body: ChildNodeSpec[]
): HTMLDetailsElement {
  const det = el(
    "details",
    { className: "fold" },
    el("summary", { className: summary.className ?? "fold-summary", focusKey: summary.focusKey }, ...summary.children),
    el("div", { className: "fold-body" }, ...body),
  );
  det.open = openKeys.has(key);
  det.addEventListener("toggle", () => {
    if (det.open) openKeys.add(key);
    else openKeys.delete(key);
  });
  return det;
}
