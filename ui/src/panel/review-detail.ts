import { applyButtonLockState, el } from "../dom";
import type { ReviewDetailData } from "../types";
import { buildReviewDetailViewModel, type ProposalSeatVM } from "./viewmodel";

export interface ReviewDetailPaneOptions {
  roundId: number;
  loading: boolean;
  error: string | null;
  data: ReviewDetailData | undefined;
  openSubdetails: Set<string>;
  resynthError: string | null;
  resynthLocked: boolean;
  resynthBusy: boolean;
  onResynthesize: (roundId: number) => Promise<void>;
  onRetryLoad?: (roundId: number) => void;
}

function renderProposalDetails(roundId: number, prop: ProposalSeatVM, openSubdetails: Set<string>): HTMLElement {
  const subKey = `prop:${roundId}:${prop.seat}`;
  const det = el(
    "details",
    { className: "sub-details" },
    el("summary", { text: prop.name, focusKey: `review:prop:${roundId}:${prop.seat}` }),
    prop.approach ? el("div", { text: prop.approach }) : null,
    prop.points.length > 0
      ? el(
          "div",
          { className: "detail-subblock" },
          el("div", { className: "sub-label-sm", text: "决策点" }),
          ...prop.points.map((pt) =>
            el(
              "div",
              { className: "detail-step" },
              el("div", { text: `${pt.question} ${pt.choice}`.trim() }),
              pt.why ? el("div", { className: "muted-text", text: pt.why }) : null,
              pt.alternatives ? el("div", { className: "muted-text", text: `考虑过的其他做法：${pt.alternatives}` }) : null,
            ),
          ),
        )
      : null,
    prop.steps.length > 0
      ? el(
          "div",
          { className: "detail-subblock" },
          el("div", { className: "sub-label-sm", text: "步骤" }),
          el("ul", { className: "bullet-list" }, ...prop.steps.map((s) => el("li", { text: s }))),
        )
      : null,
    prop.risks.length > 0
      ? el(
          "div",
          { className: "detail-subblock" },
          el("div", { className: "sub-label-sm", text: "风险" }),
          el("ul", { className: "bullet-list" }, ...prop.risks.map((s) => el("li", { text: s }))),
        )
      : null,
    prop.acceptance.length > 0
      ? el(
          "div",
          { className: "detail-subblock" },
          el("div", { className: "sub-label-sm", text: "验收" }),
          el("ul", { className: "bullet-list" }, ...prop.acceptance.map((s) => el("li", { text: s }))),
        )
      : null,
    prop.questions.length > 0
      ? el(
          "div",
          { className: "detail-subblock" },
          el("div", { className: "sub-label-sm", text: "想问你的" }),
          el("ul", { className: "bullet-list" }, ...prop.questions.map((s) => el("li", { text: s }))),
        )
      : null,
  );
  det.open = openSubdetails.has(subKey);
  det.addEventListener("toggle", () => {
    if (det.open) openSubdetails.add(subKey);
    else openSubdetails.delete(subKey);
  });
  return det;
}

export function renderReviewDetailPane(opts: ReviewDetailPaneOptions): HTMLElement {
  const { roundId, loading, error, data, openSubdetails, resynthError, resynthLocked, resynthBusy, onResynthesize, onRetryLoad } = opts;
  const pane = el("div", { className: "review-detail-pane" });

  if (loading) {
    pane.appendChild(el("div", { className: "muted-text", text: "正在加载详情…" }));
    return pane;
  }
  if (error) {
    pane.appendChild(el("div", { className: "field-error", text: error }));
    if (onRetryLoad) {
      pane.appendChild(
        el(
          "div",
          { className: "action-row" },
          el("button", {
            type: "button",
            className: "link-btn",
            text: "重试",
            focusKey: `review:retry:${roundId}`,
            onClick: () => onRetryLoad(roundId),
          }),
        ),
      );
    }
    return pane;
  }
  if (!data) {
    pane.appendChild(el("div", { className: "muted-text", text: "暂无详情。" }));
    return pane;
  }

  const d = buildReviewDetailViewModel(data);
  if (d.kind === "running") {
    pane.appendChild(el("div", { className: "muted-text", text: d.text }));
    return pane;
  }
  if (d.kind === "failed") {
    pane.appendChild(el("div", { className: "status-warning", text: d.text }));
    for (const line of d.failedLines) {
      pane.appendChild(el("div", { className: "muted-text", text: line }));
    }
    if (d.callsSummary) pane.appendChild(el("div", { className: "calls-summary muted-text", text: d.callsSummary }));
    return pane;
  }
  if (d.kind === "relay" || d.kind === "gate") {
    if (d.summary) pane.appendChild(el("div", { text: d.summary }));
    pane.appendChild(el("div", { className: "sub-label", text: d.heading }));
    pane.appendChild(el("pre", { className: "preview-box", text: d.text }));
    if (d.callsSummary) pane.appendChild(el("div", { className: "calls-summary muted-text", text: d.callsSummary }));
    return pane;
  }
  if (d.kind === "proposal") {
    if (d.summary) pane.appendChild(el("div", { text: d.summary }));
    for (const line of d.failedLines) {
      pane.appendChild(el("div", { className: "muted-text", text: line }));
    }
    if (d.proposals.length > 0) {
      pane.appendChild(el("div", { className: "sub-label", text: "各家的完整方案" }));
      for (const prop of d.proposals) {
        pane.appendChild(renderProposalDetails(roundId, prop, openSubdetails));
      }
    }
    if (d.callsSummary) pane.appendChild(el("div", { className: "calls-summary muted-text", text: d.callsSummary }));
    return pane;
  }
  if (d.kind === "compare") {
    if (d.summary) pane.appendChild(el("div", { text: d.summary }));
    for (const pt of d.points) {
      pane.appendChild(
        el(
          "div",
          { className: "detail-compare-point" },
          el("div", { className: "detail-point-q", text: pt.question }),
          el("div", { text: `GPT：${pt.gpt}` }),
          ...pt.positions.map((pos) => el("div", { text: `${pos.name}：${pos.choice}` })),
          el("div", { text: `${pt.recommendationLabel}：${pt.recommendation}` }),
          pt.reason ? el("div", { className: "muted-text", text: pt.reason }) : null,
        ),
      );
    }
    if (d.proposals.length > 0) {
      pane.appendChild(el("div", { className: "sub-label", text: "各家的完整方案" }));
      for (const prop of d.proposals) {
        pane.appendChild(renderProposalDetails(roundId, prop, openSubdetails));
      }
    }
    if (d.callsSummary) pane.appendChild(el("div", { className: "calls-summary muted-text", text: d.callsSummary }));
    return pane;
  }

  // kind === "review"
  if (d.partialNotice) {
    pane.appendChild(el("div", { className: "notice-strip", text: d.partialNotice }));
  }
  if (d.sideBySide && d.sideBySideNotice) {
    const resynthBtn = el("button", {
      type: "button",
      className: "btn btn-sm",
      text: "重新综合",
      focusKey: `review:resynth:${roundId}`,
      onClick: () => void onResynthesize(roundId),
    });
    applyButtonLockState(resynthBtn, resynthLocked, resynthBusy);
    pane.appendChild(
      el(
        "div",
        { className: "notice-strip notice-warn" },
        el("div", { text: d.sideBySideNotice }),
        el("div", { className: "action-row" }, resynthBtn),
        resynthError ? el("div", { className: "field-error", text: resynthError }) : null,
      ),
    );
  }

  if (!d.sideBySide) {
    pane.appendChild(el("div", { className: "sub-label", text: d.conclusionHeading }));
    pane.appendChild(
      el(
        "div",
        { className: "detail-conclusion" },
        d.verdictText ? el("span", { className: "tag", text: d.verdictText }) : null,
        el("span", { text: d.conclusion }),
      ),
    );
    if (d.nextSteps.length > 0) {
      pane.appendChild(el("div", { className: "sub-label-sm", text: "建议下一步" }));
      for (const step of d.nextSteps) {
        pane.appendChild(
          el(
            "div",
            { className: "detail-step" },
            el("div", { text: step.text }),
            step.doneWhen ? el("div", { className: "muted-text", text: `做到的标准：${step.doneWhen}` }) : null,
            step.basis ? el("div", { className: "muted-text", text: `依据：${step.basis}` }) : null,
          ),
        );
      }
    }
    if (d.rework.length > 0) {
      pane.appendChild(el("div", { className: "sub-label-sm", text: "处理完之前还不能算做完" }));
      pane.appendChild(el("ul", { className: "bullet-list" }, ...d.rework.map((w) => el("li", { text: w }))));
    }
    if (d.decisionQuestions.length > 0) {
      pane.appendChild(el("div", { className: "sub-label-sm", text: "需要你决定" }));
      pane.appendChild(
        el("ul", { className: "bullet-list" }, ...d.decisionQuestions.map((q) => el("li", { text: q }))),
      );
    }

    if (d.groups.length > 0) {
      pane.appendChild(el("div", { className: "sub-label", text: "逐条对比" }));
      for (const group of d.groups) {
        const gBox = el(
          "div",
          { className: "detail-group" },
          el(
            "div",
            { className: "detail-group-head" },
            el("span", { className: "detail-group-topic", text: group.topic }),
            el("span", { className: "tag", text: group.relationLabel }),
          ),
        );
        for (const cl of group.claims) {
          gBox.appendChild(el("div", { text: `${cl.seatName}：${cl.text}` }));
          if (cl.evidence) {
            gBox.appendChild(
              el("div", {
                className: "muted-text detail-evidence",
                text: `依据：${cl.evidence}${cl.notFound ? "（没能在对话里找到这句引用）" : ""}`,
              }),
            );
          }
        }
        if (group.reason) {
          gBox.appendChild(el("div", { className: "muted-text", text: group.reason }));
        }
        pane.appendChild(gBox);
      }
    }

    if (d.unadopted.length > 0) {
      pane.appendChild(el("div", { className: "sub-label", text: "没被采纳的意见" }));
      pane.appendChild(
        el(
          "ul",
          { className: "bullet-list" },
          ...d.unadopted.map((u) =>
            el("li", { text: `${u.seatName}：${u.text}${u.reason ? `（${u.reason}）` : ""}` }),
          ),
        ),
      );
    }

    if (d.uncertain.length > 0) {
      pane.appendChild(el("div", { className: "sub-label", text: "不确定的地方" }));
      pane.appendChild(el("ul", { className: "bullet-list" }, ...d.uncertain.map((u) => el("li", { text: u }))));
    }
  }

  if (d.originals.length > 0) {
    pane.appendChild(el("div", { className: "sub-label", text: "各家原话" }));
    for (const orig of d.originals) {
      const subKey = `orig:${roundId}:${orig.seat}`;
      const det = el(
        "details",
        { className: "sub-details" },
        el("summary", { text: orig.name, focusKey: `review:orig:${roundId}:${orig.seat}` }),
        orig.summary ? el("div", { className: "detail-orig-summary", text: orig.summary }) : null,
        orig.claims.length > 0
          ? el(
              "ul",
              { className: "bullet-list" },
              ...orig.claims.map((c) =>
                el("li", { text: c.evidence ? `${c.text}（依据：${c.evidence}）` : c.text }),
              ),
            )
          : null,
        orig.nextSteps.length > 0
          ? el(
              "div",
              { className: "detail-subblock" },
              el("div", { className: "sub-label-sm", text: "建议下一步" }),
              ...orig.nextSteps.map((s) =>
                el(
                  "div",
                  { className: "detail-step" },
                  el("div", { text: s.text }),
                  s.doneWhen ? el("div", { className: "muted-text", text: `做到的标准：${s.doneWhen}` }) : null,
                  s.basis ? el("div", { className: "muted-text", text: `依据：${s.basis}` }) : null,
                ),
              ),
            )
          : null,
        orig.rework.length > 0
          ? el(
              "div",
              { className: "detail-subblock" },
              el("div", { className: "sub-label-sm", text: "处理完之前还不能算做完" }),
              el("ul", { className: "bullet-list" }, ...orig.rework.map((w) => el("li", { text: w }))),
            )
          : null,
        orig.uncertain.length > 0
          ? el(
              "div",
              { className: "detail-subblock" },
              el("div", { className: "sub-label-sm", text: "不确定的地方" }),
              el("ul", { className: "bullet-list" }, ...orig.uncertain.map((u) => el("li", { text: u }))),
            )
          : null,
      );
      // Rework #22: originals default collapsed even on side_by_side, and respect user toggle across re-renders.
      det.open = openSubdetails.has(subKey);
      det.addEventListener("toggle", () => {
        if (det.open) openSubdetails.add(subKey);
        else openSubdetails.delete(subKey);
      });
      pane.appendChild(det);
    }
  }

  if (d.callsSummary) {
    pane.appendChild(el("div", { className: "calls-summary muted-text", text: d.callsSummary }));
  }
  return pane;
}
