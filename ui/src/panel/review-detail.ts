import { applyButtonLockState, el, fieldError, seatMark, verdictMark } from "../dom";
import type { ReviewDetailData } from "../types";
import { block, facts, gptLine, listBlock, remembered, seatLine, seatText } from "./parts";
import {
  buildReviewDetailViewModel,
  type ProposalSeatVM,
  type ReviewDetailViewModel,
  type ReviewSeatOriginalVM,
  type SeatTextVM,
} from "./viewmodel";

export interface ReviewDetailPaneOptions {
  roundId: number;
  loading: boolean;
  error: string | null;
  data: ReviewDetailData | undefined;
  /** Its message has been edited since. Known from the list: the loaded detail may be older. */
  superseded: boolean;
  openSubdetails: Set<string>;
  resynthError: string | null;
  resynthLocked: boolean;
  resynthBusy: boolean;
  onResynthesize: (roundId: number) => Promise<void>;
  onRetryLoad?: (roundId: number) => void;
}

type Step = { text: string; doneWhen: string; basis: string };
type ReviewVM = Extract<ReviewDetailViewModel, { kind: "review" }>;
type CompareVM = Extract<ReviewDetailViewModel, { kind: "compare" }>;

const muted = (text: string): HTMLElement => el("p", { className: "muted-text", text });

function steps(items: Step[]): HTMLElement | null {
  return items.length === 0
    ? null
    : el(
        "ul",
        { className: "bullet-list" },
        ...items.map((s) => el("li", null, s.text, facts(["做到的标准", s.doneWhen], ["依据", s.basis]))),
      );
}

function calls(lines: SeatTextVM[]): HTMLElement | null {
  return lines.length === 0
    ? null
    : block(
        "调用和花费",
        el(
          "ul",
          { className: "calls" },
          ...lines.map((c) => el("li", null, el("span", { text: c.name }), el("span", { text: c.text }))),
        ),
      );
}

function proposal(roundId: number, prop: ProposalSeatVM, openSubdetails: Set<string>): HTMLElement {
  return remembered(
    openSubdetails,
    `prop:${roundId}:${prop.seat}`,
    { focusKey: `review:prop:${roundId}:${prop.seat}`, children: [seatMark(prop), prop.name] },
    prop.approach ? el("p", { text: prop.approach }) : null,
    prop.points.length > 0
      ? block(
          "决策点",
          el(
            "ul",
            { className: "bullet-list" },
            ...prop.points.map((pt) =>
              el(
                "li",
                null,
                el("strong", { text: pt.question }),
                " ",
                pt.choice,
                facts(["理由", pt.why], ["其他做法", pt.alternatives]),
              ),
            ),
          ),
        )
      : null,
    listBlock("步骤", prop.steps),
    listBlock("风险", prop.risks),
    listBlock("验收", prop.acceptance),
    listBlock("想问你的", prop.questions),
  );
}

function proposals(roundId: number, items: ProposalSeatVM[], openSubdetails: Set<string>): HTMLElement | null {
  return items.length === 0 ? null : block("各家的完整方案", ...items.map((p) => proposal(roundId, p, openSubdetails)));
}

function original(roundId: number, orig: ReviewSeatOriginalVM, openSubdetails: Set<string>): HTMLElement {
  return remembered(
    openSubdetails,
    `orig:${roundId}:${orig.seat}`,
    { focusKey: `review:orig:${roundId}:${orig.seat}`, children: [seatMark(orig), orig.name] },
    orig.summary ? el("p", { text: orig.summary }) : null,
    orig.claims.length > 0
      ? el(
          "ul",
          { className: "bullet-list" },
          ...orig.claims.map((c) => el("li", null, c.text, facts(["依据", c.evidence]))),
        )
      : null,
    orig.nextSteps.length > 0 ? block("建议下一步", steps(orig.nextSteps)) : null,
    listBlock("必须先处理，才能算做完", orig.rework),
    listBlock("不确定的地方", orig.uncertain),
  );
}

function comparePoint(pt: CompareVM["points"][number]): HTMLElement {
  return el(
    "div",
    { className: "matter" },
    el("div", { className: "matter-head" }, el("strong", { text: pt.question })),
    gptLine(pt.gpt),
    ...pt.positions.map((pos) => seatText({ seat: pos.seat, name: pos.name, text: pos.choice })),
    el(
      "div",
      { className: "matter-outcome" },
      el("span", { className: "matter-outcome-label", text: pt.recommendationLabel }),
      el("div", { className: "matter-outcome-text", text: pt.recommendation }),
      pt.reason ? muted(pt.reason) : null,
    ),
  );
}

function reviewBody(d: ReviewVM): Array<HTMLElement | null> {
  return [
    el(
      "div",
      { className: "conclusion" },
      el(
        "div",
        { className: "conclusion-head" },
        d.verdictText ? verdictMark(d.verdict) : null,
        el("strong", { text: d.verdictText || "评审结论" }),
        d.onlyName ? el("span", { className: "muted-text", text: `仅 ${d.onlyName} 参与` }) : null,
      ),
      el("p", { text: d.conclusion }),
    ),
    d.nextSteps.length > 0 ? block("建议下一步", steps(d.nextSteps)) : null,
    listBlock("必须先处理，才能算做完", d.rework),
    listBlock("需要你决定", d.decisionQuestions),
    d.groups.length > 0
      ? block(
          "逐条对比",
          ...d.groups.map((group) =>
            el(
              "div",
              { className: "matter" },
              el(
                "div",
                { className: "matter-head" },
                el("strong", { text: group.topic }),
                el("span", { className: `relation relation-${group.relation}`, text: group.relationLabel }),
              ),
              ...group.claims.map((cl) =>
                seatLine(
                  cl,
                  el("div", { className: "seat-line-text", text: cl.text }),
                  cl.evidence
                    ? el("div", {
                        className: "evidence",
                        text: `依据：${cl.evidence}${cl.notFound ? "（没能在对话里找到这句引用）" : ""}`,
                      })
                    : null,
                ),
              ),
              group.reason ? el("p", { className: "matter-reason", text: group.reason }) : null,
            ),
          ),
        )
      : null,
    d.unadopted.length > 0
      ? block(
          "没被采纳的意见",
          ...d.unadopted.map((u) =>
            seatLine(
              u,
              el("div", { className: "seat-line-text", text: u.text }),
              u.reason ? el("div", { className: "evidence", text: u.reason }) : null,
            ),
          ),
        )
      : null,
    listBlock("不确定的地方", d.uncertain),
  ];
}

export function renderReviewDetailPane(opts: ReviewDetailPaneOptions): HTMLElement {
  const { roundId, loading, error, data, openSubdetails, onRetryLoad } = opts;
  const pane = (...children: Array<HTMLElement | null>): HTMLElement =>
    el("div", { className: "review-detail" }, ...children);

  if (loading) return pane(muted("正在加载详情…"));
  if (error) {
    return pane(
      fieldError(error),
      onRetryLoad
        ? el(
            "div",
            { className: "action-row" },
            el("button", {
              type: "button",
              className: "btn btn-sm",
              text: "重试",
              focusKey: `review:retry:${roundId}`,
              onClick: () => onRetryLoad(roundId),
            }),
          )
        : null,
    );
  }
  if (!data) return pane(muted("暂无详情。"));

  const d = buildReviewDetailViewModel(data);
  const outdated = opts.superseded || data.round?.superseded === true;
  const outdatedNote = outdated ? muted("你后来改写或撤回了这条消息，这条记录只供查阅。") : null;
  switch (d.kind) {
    case "running":
      return pane(muted(d.text));
    case "failed":
      return pane(
        el("p", { className: "status-warning", text: d.text }),
        ...d.failed.map((line) => seatText(line)),
        calls(d.calls),
      );
    case "relay":
    case "gate":
      return pane(
        outdatedNote,
        d.summary ? el("p", { text: d.summary }) : null,
        block(d.heading, el("pre", { className: "preview-box", text: d.text })),
        calls(d.calls),
      );
    case "proposal":
      return pane(
        outdatedNote,
        d.summary ? el("p", { text: d.summary }) : null,
        ...d.failed.map((line) => seatText(line)),
        proposals(roundId, d.proposals, openSubdetails),
        calls(d.calls),
      );
    case "compare":
      return pane(
        outdatedNote,
        d.summary ? el("p", { text: d.summary }) : null,
        ...d.points.map(comparePoint),
        proposals(roundId, d.proposals, openSubdetails),
        calls(d.calls),
      );
    case "review": {
      const resynthBtn = el("button", {
        type: "button",
        className: "btn btn-sm",
        text: "重新综合",
        focusKey: `review:resynth:${roundId}`,
        onClick: () => void opts.onResynthesize(roundId),
      });
      applyButtonLockState(resynthBtn, opts.resynthLocked, opts.resynthBusy);
      return pane(
        outdatedNote,
        d.partialNotice ? el("div", { className: "notice", text: d.partialNotice }) : null,
        d.sideBySideNotice
          ? el(
              "div",
              { className: "notice notice-warn" },
              el("div", { text: d.sideBySideNotice }),
              outdated ? null : el("div", { className: "action-row" }, resynthBtn),
              outdated ? null : fieldError(opts.resynthError),
            )
          : null,
        ...(d.sideBySide ? [] : reviewBody(d)),
        d.originals.length > 0
          ? block("各家原话", ...d.originals.map((orig) => original(roundId, orig, openSubdetails)))
          : null,
        calls(d.calls),
      );
    }
  }
}
