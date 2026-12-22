import { el, stroked, svgEl } from "../dom";
import type { TrailPointVM } from "./viewmodel";

/**
 * The course at the top of the panel, drawn the way a chart shows depths. The dashed line is the
 * way to the goal, the solid one the way the conversation has actually gone, one mark per checked
 * turn. Off the line the ground gets shallower: first "maybe off", then "off the goal".
 *
 * Horizontal positions are in turns and stretched by the browser, so the drawing follows the width
 * of the panel without measuring it. Vertical positions are in pixels.
 */

/** Each zone of the chart, from the line outwards: where it ends, and where the course runs in it. */
export const ZONES = [
  { label: "方向正常", bottom: 62, line: 40 },
  { label: "可能偏离", bottom: 90, line: 76 },
  { label: "已偏离目标", bottom: 118, line: 104 },
] as const;

/** How far off the course a verdict lies. A turn that could not be checked says nothing about it. */
function depthOf(verdict: string | null): number | null {
  switch (verdict) {
    case "on_track":
    // Going round in circles leads nowhere, but not away from the line either.
    case "looping":
      return 0;
    case "maybe_off":
      return 1;
    case "off_goal":
      return 2;
    default:
      return null;
  }
}

export interface TrailGeometry {
  /** Each point's zone, in the order given. */
  depth: number[];
  /** How many zones the drawing needs. */
  zones: number;
  /** The stretches that led to a turn on the line. */
  on: string;
  /** The stretches that led to a turn off it, or round in a circle. */
  off: string;
}

const round = (n: number): number => Math.round(n * 100) / 100;

export function trailGeometry(points: Array<{ verdict: string | null }>): TrailGeometry {
  let last = 0;
  // Without a verdict of its own a turn stays where the one before it was.
  const depth = points.map((point) => (last = depthOf(point.verdict) ?? last));
  const y = depth.map((d) => ZONES[d].line);
  const known = (i: number): boolean => i >= 0 && i < points.length && depthOf(points[i].verdict) !== null;

  // The line keeps going where it was heading only if it goes on the same way after the point.
  // Everywhere else it levels out, so that it never leaves the zone of the turn it stands for.
  const slope = (i: number): number => {
    if (!known(i - 1) || !known(i + 1)) return 0;
    const [before, after] = [y[i] - y[i - 1], y[i + 1] - y[i]];
    return before * after > 0 ? (2 * before * after) / (before + after) : 0;
  };

  let on = "";
  let off = "";
  for (let i = 1; i < points.length; i++) {
    // Nobody knows which way it went into or out of a turn that could not be checked.
    if (!known(i - 1) || !known(i)) continue;
    const reach = 0.42;
    const stretch =
      `M${i - 0.5} ${y[i - 1]}` +
      `C${round(i - 0.5 + reach)} ${round(y[i - 1] + slope(i - 1) * reach)}` +
      ` ${round(i + 0.5 - reach)} ${round(y[i] - slope(i) * reach)} ${i + 0.5} ${y[i]}`;
    if (points[i].verdict === "on_track") on += stretch;
    else off += stretch;
  }
  return { depth, zones: Math.max(0, ...depth) + 1, on, off };
}

/** The whole course in one sentence, for those who do not see the drawing. */
export function trailSummary(points: TrailPointVM[]): string {
  const runs: Array<{ from: number; to: number; label: string }> = [];
  for (const point of points) {
    const last = runs[runs.length - 1];
    if (last && last.label === point.label) last.to = point.turn;
    else runs.push({ from: point.turn, to: point.turn, label: point.label });
  }
  return runs
    .map((run) => (run.from === run.to ? `第 ${run.from} 轮${run.label}` : `第 ${run.from} 到 ${run.to} 轮${run.label}`))
    .join("，");
}

/**
 * Which points carry the number of their turn, by index. A stretch of equal verdicts is numbered
 * where it begins. In order of weight, and a number that would run into one already set is left out.
 */
export function numberedPoints(points: TrailPointVM[], selected: number | null): Set<number> {
  const starts = points.flatMap((point, i) => (i === 0 || point.verdict !== points[i - 1].verdict ? [i] : []));
  const wanted = [points.findIndex((p) => p.current), points.findIndex((p) => p.turn === selected), ...starts.reverse()];
  // From turn 100 on a number is wider than the room of one turn when the panel is narrow.
  const apart = points.length > 10 && points.some((p) => p.turn >= 100) ? 2 : 1;
  const placed: number[] = [];
  for (const i of wanted) {
    if (i >= 0 && placed.every((other) => Math.abs(other - i) >= apart)) placed.push(i);
  }
  return new Set(placed);
}

type Mark = Pick<TrailPointVM, "verdict" | "reviewed" | "current">;

/** One turn on the course: a dot, a ringed dot once reviewed, a circle back, or a cross. */
function pointMark(point: Mark, viewBox = "-14 -14 28 36"): SVGElement {
  const dot = (r: number): SVGElement => svgEl("circle", { r: String(r), fill: "currentColor" });
  const ring = (r: number, width: number): SVGElement =>
    svgEl("circle", { ...stroked, class: "point-ring", r: String(r), "stroke-width": String(width) });
  const mark = (...shapes: SVGElement[]): SVGElement =>
    svgEl(
      "svg",
      { class: `point point-${point.verdict ?? "none"}`, viewBox, "aria-hidden": "true" },
      ...shapes,
    );

  if (point.verdict === null) {
    const r = point.current ? 5.5 : 3.75;
    return mark(svgEl("path", { ...stroked, d: `M${-r} ${-r}L${r} ${r}M${r} ${-r}L${-r} ${r}`, "stroke-width": point.current ? "2.75" : "1.9" }));
  }
  if (point.verdict === "looping") {
    // Round once and back to where it started. Nothing inside it, or it would pass for a reviewed turn.
    return point.current
      ? mark(svgEl("path", { ...stroked, d: "M-8 0C4 0 9.5 4.5 9.5 10A9 8.5 0 0 1-9 10C-9 4.5-4 0 2 0", "stroke-width": "3.25" }))
      : mark(svgEl("path", { ...stroked, d: "M-7 0C3 0 8 4 8 9A7.5 7 0 0 1-7 9C-7 4-3 0 1.5 0", "stroke-width": "2.5" }));
  }
  if (point.current) return point.reviewed ? mark(ring(9.5, 2.5), dot(5)) : mark(dot(7.5));
  return point.reviewed ? mark(ring(5.75, 2), dot(2.25)) : mark(dot(3.75));
}

/** What the marks mean that do not explain themselves, as far as the drawing has them. */
function trailLegend(points: TrailPointVM[], mentionPicking: boolean): HTMLElement | null {
  const known: Array<[has: (p: TrailPointVM) => boolean, mark: Mark, viewBox: string, text: string]> = [
    [(p) => p.reviewed && p.verdict !== "looping", { verdict: "", reviewed: true, current: false }, "-8 -8 16 16", "评审过"],
    [(p) => p.verdict === "looping", { verdict: "looping", reviewed: false, current: false }, "-10 -3 20 20", "原地打转"],
    [(p) => p.verdict === null, { verdict: null, reviewed: false, current: false }, "-8 -8 16 16", "没查成"],
  ];
  const present = known.filter(([has]) => points.some(has));
  if (present.length === 0) return null;
  return el(
    "p",
    { className: "trail-legend" },
    ...present.map(([, mark, viewBox, text]) => el("span", null, pointMark(mark, viewBox), text)),
    mentionPicking ? el("span", { text: "点一轮看理由" }) : null,
  );
}

export interface TrailOptions {
  points: TrailPointVM[];
  /** The turn whose finding is spelled out below the course, if the reader picked one. */
  selected: number | null;
  /** The reader has not picked a turn yet, and may not know that it can be done. */
  mentionPicking: boolean;
  onSelect: (turn: number | null) => void;
}

export function renderTrail({ points, selected, mentionPicking, onSelect }: TrailOptions): HTMLElement {
  const { depth, zones, on, off } = trailGeometry(points);
  const height = ZONES[zones - 1].bottom;
  const current = points.findIndex((p) => p.current);

  const chart = el("div", { className: "trail-chart" });
  chart.style.height = `${height}px`;
  chart.appendChild(el("span", { className: "trail-axis", text: "轮次", ariaHidden: "true" }));
  ZONES.slice(0, zones).forEach((zone, idx) => {
    const isHere = current >= 0 && depth[current] === idx && points[current].verdict !== null && points[current].verdict !== "looping";
    const band = el(
      "div",
      { className: `trail-zone zone-${idx}${isHere ? " is-here" : ""}`, ariaHidden: "true" },
      el("span", { text: zone.label }),
    );
    const top = idx === 0 ? 0 : ZONES[idx - 1].bottom;
    band.style.top = `${top}px`;
    band.style.height = `${zone.bottom - top}px`;
    band.style.setProperty("--line", `${zone.line - top}px`);
    chart.appendChild(band);
  });
  const goal = el("span", { className: "trail-goal", ariaHidden: "true" });
  goal.style.top = `${ZONES[0].line}px`;
  chart.appendChild(goal);

  // One stop for the Tab key; the arrow keys walk along the course.
  const stop = points.find((p) => p.turn === selected) ?? points[current] ?? points[points.length - 1];
  const numbered = numberedPoints(points, selected);
  const marks: HTMLElement[] = points.map((point, idx) => {
    const says = `第 ${point.turn} 轮：${point.label}${point.reviewed ? "（评审过）" : ""}`;
    const mark: HTMLElement = el(
      "button",
      {
        type: "button",
        className: point.current ? "trail-mark is-current" : "trail-mark",
        title: says,
        ariaLabel: says,
        ariaExpanded: String(point.turn === selected),
        attrs: point.turn === selected ? { "aria-describedby": "trail-note" } : undefined,
        tabIndex: point === stop ? 0 : -1,
        focusKey: `trail:${point.turn}`,
        onClick: () => onSelect(point.turn === selected ? null : point.turn),
        onFocus: () => marks.forEach((m) => (m.tabIndex = m === mark ? 0 : -1)),
        onKeyDown: (e) => {
          const to = { ArrowLeft: idx - 1, ArrowRight: idx + 1, Home: 0, End: marks.length - 1 }[e.key];
          if (to === undefined) return;
          e.preventDefault();
          marks[to]?.focus();
        },
      },
      numbered.has(idx) ? el("span", { className: `trail-number number-${point.verdict ?? "none"}`, text: String(point.turn) }) : null,
      pointMark(point),
    );
    mark.style.setProperty("--y", `${ZONES[depth[idx]].line}px`);
    return mark;
  });

  const run = el(
    "div",
    { className: "trail-run", role: "group", ariaLabel: `最近各轮的方向：${trailSummary(points)}` },
    svgEl(
      "svg",
      { class: "trail-line", viewBox: `0 0 ${points.length} ${height}`, preserveAspectRatio: "none", "aria-hidden": "true" },
      ...(off ? [svgEl("path", { class: "line-off", d: off })] : []),
      ...(on ? [svgEl("path", { class: "line-on", d: on })] : []),
    ),
    ...marks,
  );
  run.style.setProperty("--turns", String(points.length));
  chart.appendChild(run);

  const picked = points.find((p) => p.turn === selected);
  return el(
    "div",
    { className: "trail" },
    chart,
    picked
      ? el(
          "p",
          { className: "trail-note", id: "trail-note" },
          el("strong", { text: `第 ${picked.turn} 轮${picked.label}` }),
          picked.reviewed ? "（评审过）" : null,
          picked.reason ? `：${picked.reason}` : null,
        )
      : trailLegend(points, mentionPicking),
  );
}
