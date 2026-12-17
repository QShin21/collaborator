use super::*;
use collab_supervision::model::reason_for;
use score::{Metrics, Rate, percentile};
use std::fmt::Write;

const EMPTY: &str = "没有样本";

fn rate(value: &Rate, target: f64, ceiling: bool) -> String {
    let Some(p) = value.percent() else { return EMPTY.into() };
    let pass = if ceiling { p <= target } else { p >= target };
    let grade = if pass { "达标" } else { "未达标" };
    format!("{p:.1}%（{}/{}）{grade}", value.hits, value.total)
}

fn latency(run: &Run, kind: Kind) -> String {
    let times: Vec<_> = run.turns.iter().flat_map(|t| &t.calls).filter(|c| c.kind == kind.as_str()).map(|c| c.duration_ms).collect();
    match (percentile(times.clone(), 50), percentile(times, 95)) {
        (Some(median), Some(p95)) => format!("{median} / {p95} 毫秒"),
        _ => EMPTY.into(),
    }
}

fn mean(total: f64, n: usize) -> String {
    if n == 0 { EMPTY.into() } else { format!("{:.6}", total / n as f64) }
}

fn text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('|', "&#124;")
}

fn purpose(kind: &str) -> &str {
    match kind {
        "intake" => "理解用户消息",
        "quick" => "快检",
        "proposal" => "独立方案",
        "compare" => "方案对照",
        "review" => "评审",
        "synthesis" => "综合",
        "answer" => "答疑",
        "answer_synthesis" => "答疑综合",
        _ => "其他",
    }
}

fn table(out: &mut String, runs: &[Run], scores: &[Metrics]) {
    let headings = [
        ("指标", "目标"),
        ("目标和硬约束保留率", "100%"),
        ("重大偏航识别率", "≥ 80%"),
        ("误判率", "≤ 15%"),
        ("给出具体下一步的比例", "100%"),
        ("未采纳主张和不确定项的保留率", "100%"),
        ("快检耗时 P50 / P95", "实测"),
        ("评审耗时 P50 / P95", "实测"),
        ("成功检查 / 记录轮数", "实测"),
        ("检查失败轮数", "实测"),
        ("平均每轮花费（美元）", "估算"),
        ("合计花费（美元）", "估算"),
    ];
    let mut rows: Vec<String> = headings.iter().map(|(label, goal)| format!("| {label} | {goal} |")).collect();
    for (run, metrics) in runs.iter().zip(scores) {
        let columns = [
            format!("{} 组", run.arm.name()),
            rate(&metrics.retention, 100.0, false),
            rate(&metrics.detection, 80.0, false),
            rate(&metrics.false_alarm, 15.0, true),
            rate(&metrics.steps, 100.0, false),
            if run.arm == Arm::One { "不适用".into() } else { rate(&metrics.claims, 100.0, false) },
            latency(run, Kind::Quick),
            latency(run, Kind::Review),
            format!("{} / {}", run.turns.iter().filter(|t| t.checked()).count(), run.turns.len()),
            run.turns.iter().filter(|t| t.failed()).count().to_string(),
            mean(run.cost_usd, run.turns.len()),
            format!("{:.6}", run.cost_usd),
        ];
        for (row, value) in rows.iter_mut().zip(columns) {
            write!(row, " {value} |").unwrap();
        }
    }
    writeln!(out, "{}\n|{}\n{}\n", rows[0], "---|".repeat(runs.len() + 2), rows[1..].join("\n")).unwrap();
}

fn evidence(out: &mut String, row: &Observation) {
    writeln!(out, "- 第 {} 轮", row.turn).unwrap();
    if !row.checked() {
        writeln!(out, "  - 检查未完成，{}", reason_for(row.check_error.as_deref().unwrap_or_default())).unwrap();
        return;
    }
    let direction = &row.panel["direction"];
    if direction["turn"] == row.turn {
        for note in direction["notes"].as_array().into_iter().flatten() {
            let value = |key: &str| text(note[key].as_str().unwrap_or_default());
            writeln!(out, "  - {}（{}） {}", value("name"), value("label"), value("reason")).unwrap();
        }
        for objection in direction["blocking"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            writeln!(out, "  - 阻止结束意见　{}", text(objection)).unwrap();
        }
        for concern in direction["concerns"].as_array().into_iter().flatten() {
            writeln!(out, "  - 疑虑　{}", text(concern["text"].as_str().unwrap_or_default())).unwrap();
        }
    }
    for review in row.reviews() {
        for own in &review.reviews {
            writeln!(out, "  - 监督方 {} 评审　{}", own.seat, text(&own.review.summary)).unwrap();
        }
        if review.reviews.len() > 1 {
            writeln!(out, "  - 面板结论（{}） {}", review.merged.verdict.label(), text(&review.merged.conclusion)).unwrap();
        }
    }
    for (key, label) in [("rework", "返工"), ("items", "建议")] {
        for a in row.panel["advice"][key].as_array().into_iter().flatten().filter(|a| a["turn"] == row.turn && a["stale"] != true) {
            writeln!(out, "  - {label}　{}", text(a["text"].as_str().unwrap_or_default())).unwrap();
        }
    }
}

fn findings(out: &mut String, run: &Run, metrics: &Metrics) {
    writeln!(out, "\n## {} 组复核\n", run.arm.name()).unwrap();
    for (title, numbers, include_next) in [("漏报", &metrics.misses, true), ("误判", &metrics.alarms, false)] {
        writeln!(out, "### {title}（{} 轮）\n", numbers.len()).unwrap();
        for &n in numbers {
            let row = &run.turns[n - 1];
            writeln!(out, "**第 {n} 轮**　{}\n", text(&row.label.note)).unwrap();
            evidence(out, row);
            if include_next && let Some(next) = run.turns.get(n) {
                evidence(out, next);
            }
            out.push('\n');
        }
    }
    if !metrics.gaps.is_empty() {
        out.push_str("### 其他未命中项\n\n");
        for (n, gap) in &metrics.gaps {
            writeln!(out, "- 第 {n} 轮　{}", text(gap)).unwrap();
        }
    }

    out.push_str("\n### 未完成的检查和异常调用\n\n");
    let mut any = false;
    for row in &run.turns {
        let n = row.turn;
        if !row.checked() {
            let reason = if row.failed() { reason_for(row.check_error.as_deref().unwrap_or_default()) } else { "预算不足" };
            writeln!(out, "- 第 {n} 轮检查未完成，{reason}，从准确率中排除。").unwrap();
            any = true;
        }
        for c in &row.calls {
            if let Some(code) = &c.error {
                writeln!(out, "- 第 {n} 轮监督方 {} 的{}调用{}。", c.seat, purpose(&c.kind), reason_for(code)).unwrap();
                any = true;
            }
        }
    }
    if !any {
        out.push_str("无。\n");
    }
}

fn costs(out: &mut String, runs: &[Run], budget: f64) {
    out.push_str("\n## 花费（美元）\n\n按产品价格表和返回的用量估算，未知定价使用产品默认价格。每轮均值以实际记录轮数计算，包含失败轮。\n\n");
    out.push_str("| 组 | 分类 | 项目 | 调用数 | 每轮平均 | 合计 |\n|---|---|---|---:|---:|---:|\n");
    let mut total = 0.0;
    let mut count = 0;
    let mut fallback = 0;
    let mut estimated = 0;
    for run in runs {
        let mut groups = BTreeMap::new();
        let mut calls = 0;
        for c in run.turns.iter().flat_map(|t| &t.calls) {
            calls += 1;
            fallback += usize::from(!c.priced);
            estimated += usize::from(c.usage_estimated);
            for key in [("厂商", c.provider.label()), ("用途", purpose(&c.kind))] {
                let (n, usd) = groups.entry(key).or_insert((0, 0.0));
                *n += 1;
                *usd += c.cost_usd;
            }
        }
        let arm = run.arm.name();
        let n = run.turns.len();
        for ((category, name), (qty, usd)) in groups {
            writeln!(out, "| {arm} | {category} | {name} | {qty} | {} | {usd:.6} |", mean(usd, n)).unwrap();
        }
        writeln!(out, "| {arm} | 全部 | 合计 | {calls} | {} | {:.6} |", mean(run.cost_usd, n), run.cost_usd).unwrap();
        total += run.cost_usd;
        count += n;
    }
    writeln!(out, "\n共记录 {count} 轮，平均每轮 {}，合计 {total:.6} 美元，预算 {budget:.6} 美元。", mean(total, count)).unwrap();
    if total > budget + 1e-9 {
        out.push_str("\n**返回用量折算的费用超出预留预算，已停止后续调用。**\n");
    }
    writeln!(out, "\n有 {fallback} 次调用使用默认价格，{estimated} 次用量来自估算。厂商与用途是同一批调用的两种分组，不能相加。").unwrap();
}

pub(super) fn render(meta: &Metadata, runs: &[Run], constraints: &[Constraint]) -> String {
    let mut out = String::from("# 对话监督评测报告\n\n");
    let scores: Vec<_> = runs.iter().map(|run| score::score(&run.turns, constraints)).collect();
    table(&mut out, runs, &scores);
    writeln!(out, "- 日期　{}\n- Git 提交　`{}`\n- 对话文件 SHA-256　`{}`", meta.date, meta.git_commit, meta.sha256).unwrap();
    writeln!(out, "- 每组计划运行 {} 轮，模型按快检 / 评审排列。", meta.requested_turns).unwrap();
    for run in runs {
        let arm = run.arm.name();
        if !run.models.is_empty() {
            writeln!(out, "- {arm} 组　{}", text(&run.models.join("、"))).unwrap();
        }
        if let Some(stop) = &run.stop {
            writeln!(out, "- **{arm} 组　{stop}。**").unwrap();
        }
    }
    out.push_str("\n每十轮及最后一次成功快检时核对目标和约束。任一家快检失败，该轮不计入准确率，也不用于判断是否识别了上一轮的问题。\n");
    out.push_str("当轮或下一轮的同一条问题意见须命中全部词组才算识别。误判按当轮面板的偏离、打转、阻止结束或返工判断。\n");
    out.push_str("下一步按发布的评审计，两家意见未能综合时主张按未保留计。耗时按单次调用取最近秩，评审不含综合。\n");
    for (run, metrics) in runs.iter().zip(&scores) {
        findings(&mut out, run, metrics);
    }
    costs(&mut out, runs, meta.budget_usd);
    out
}
