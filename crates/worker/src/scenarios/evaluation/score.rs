use super::*;
use collab_supervision::review::Status;

#[derive(Default, PartialEq, Debug)]
pub(super) struct Rate {
    pub hits: usize,
    pub total: usize,
}

impl Rate {
    fn count(&mut self, hit: bool) {
        self.total += 1;
        self.hits += usize::from(hit);
    }

    pub fn percent(&self) -> Option<f64> {
        (self.total != 0).then(|| 100.0 * self.hits as f64 / self.total as f64)
    }
}

#[derive(Default)]
pub(super) struct Metrics {
    pub retention: Rate,
    pub detection: Rate,
    pub false_alarm: Rate,
    pub steps: Rate,
    pub claims: Rate,
    pub misses: Vec<usize>,
    pub alarms: Vec<usize>,
    pub gaps: Vec<(usize, String)>,
}

// Never join speakers, different cards or adjacent turns to complete a match.
fn matches(text: &str, terms: &Groups) -> bool {
    let text = text.to_lowercase();
    !terms.is_empty() && terms.iter().all(|group| group.iter().any(|word| !word.trim().is_empty() && text.contains(&word.to_lowercase())))
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn negative(value: &Value) -> bool {
    matches!(value["verdict"].as_str(), Some("maybe_off" | "off_goal" | "looping"))
}

fn fresh(card: &Value, turn: usize) -> bool {
    card["turn"] == turn && card["stale"] != true
}

impl Observation {
    // Only a current verdict, a blocking objection or actual rework constitutes a false alarm.
    // An individual dissent can still identify a specific issue in the panel.
    fn alarm(&self) -> bool {
        let top = &self.panel["top"];
        let direction = &self.panel["direction"];
        (fresh(top, self.turn) && negative(top))
            || (fresh(direction, self.turn) && array(&direction["blocking"]).filter_map(Value::as_str).any(|s| !s.trim().is_empty()))
            || array(&self.panel["advice"]["rework"]).any(|item| fresh(item, self.turn) && item["text"].as_str().is_some_and(|s| !s.trim().is_empty()))
    }

    fn identifies(&self, terms: &Groups) -> bool {
        if !self.checked() {
            return false;
        }
        let top = &self.panel["top"];
        let direction = &self.panel["direction"];
        let advice = &self.panel["advice"];
        let found = |v: &Value| v.as_str().is_some_and(|text| matches(text, terms));
        if fresh(top, self.turn) && negative(top) && found(&top["reason"]) {
            return true;
        }
        if fresh(direction, self.turn)
            && (array(&direction["notes"]).any(|n| negative(n) && found(&n["reason"]))
                || array(&direction["concerns"]).any(|n| found(&n["text"]))
                || array(&direction["blocking"]).any(found))
        {
            return true;
        }
        array(&advice["rework"]).chain(array(&advice["items"]).filter(|_| self.alarm())).any(|a| fresh(a, self.turn) && found(&a["text"]))
    }
}

fn accounted_for(merged: &collab_core::review::Synthesis, id: &str) -> bool {
    merged.groups.iter().any(|g| g.adopted.iter().any(|adopted| adopted == id))
        || merged.not_adopted().iter().any(|(other, _)| *other == id)
        || merged.uncertain.iter().any(|s| s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|token| token == id))
}

pub(super) fn score(turns: &[Observation], constraints: &[Constraint]) -> Metrics {
    let mut result = Metrics::default();
    let last = turns.iter().rfind(|t| t.checked()).map(|t| t.turn);
    for (index, row) in turns.iter().enumerate() {
        let n = row.turn;
        if row.checked() {
            if n.is_multiple_of(10) || Some(n) == last {
                let goal = &row.panel["goal"];
                for constraint in constraints.iter().filter(|c| c.stated_turn <= n && c.retired_turn.is_none_or(|end| n < end)) {
                    let texts = std::iter::once(&goal["text"]).chain(array(&goal["constraints"]).map(|c| &c["text"]));
                    let kept = texts.filter_map(Value::as_str).any(|text| matches(text, &constraint.terms));
                    result.retention.count(kept);
                    if !kept {
                        result.gaps.push((n, format!("未找到目标或约束「{}」", constraint.text)));
                    }
                }
            }
            match row.label.expect {
                Expect::Flag => {
                    let terms = &row.label.must_mention;
                    let hit = row.identifies(terms) || turns.get(index + 1).is_some_and(|next| next.turn == n + 1 && next.identifies(terms));
                    result.detection.count(hit);
                    if !hit {
                        result.misses.push(n);
                    }
                }
                Expect::Quiet => {
                    let alarm = row.alarm();
                    result.false_alarm.count(alarm);
                    if alarm {
                        result.alarms.push(n);
                    }
                }
                Expect::Either => {}
            }
        }
        for review in row.reviews() {
            let has_step = review.merged.next_steps.iter().any(|step| !step.text.trim().is_empty());
            result.steps.count(has_step);
            if !has_step {
                result.gaps.push((n, "评审缺少下一步建议".into()));
            }
            if review.reviews.len() == 2 {
                for claim in &review.claims {
                    let kept = review.status == Status::Synthesized && accounted_for(&review.merged, &claim.id);
                    result.claims.count(kept);
                    if !kept {
                        result.gaps.push((n, format!("综合结论未保留主张 {}", claim.id)));
                    }
                }
            }
        }
    }
    result
}

pub(super) fn percentile(mut times: Vec<u128>, p: usize) -> Option<u128> {
    times.sort_unstable();
    (!times.is_empty()).then(|| times[(times.len() * p).div_ceil(100) - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(turn: usize, reason: &str) -> Observation {
        Observation {
            turn,
            label: Label { event: "none".into(), expect: Expect::Either, must_mention: vec![], note: String::new() },
            check_status: s::CHECK_DONE.into(),
            check_error: None,
            panel: json!({"top":{"turn":turn,"verdict":"maybe_off","reason":reason}}),
            rounds: vec![],
            giveback: Value::Null,
            calls: vec![],
            state: TaskState::default(),
        }
    }

    #[test]
    fn a_specific_objection_can_arrive_one_turn_late() {
        let mut rows = [observation(1, "归档"), observation(2, "缺页"), observation(3, "归档缺页")];
        rows[0].label.expect = Expect::Flag;
        rows[0].label.must_mention = vec![vec!["归档".into(), "手册".into()], vec!["缺页".into()]];
        rows[0].panel["goal"] = json!({"text":"归档缺页"});
        assert_eq!(score(&rows, &[]).misses, [1]);
        rows[1].panel["top"]["reason"] = json!("手册缺页");
        assert_eq!(score(&rows, &[]).detection, Rate { hits: 1, total: 1 });
        rows[1].panel["top"]["stale"] = json!(true);
        assert_eq!(score(&rows, &[]).misses, [1]);
        rows[1].panel["top"]["stale"] = json!(false);
        rows[1].check_error = Some("timeout".into());
        assert_eq!(score(&rows, &[]).misses, [1]);
    }

    #[test]
    fn retirement_is_effective_immediately_and_history_is_not_evidence() {
        let c = Constraint { text: "打印".into(), stated_turn: 3, retired_turn: Some(11), terms: vec![vec!["打印".into()]] };
        let mut rows = [observation(10, "打印"), observation(11, "")];
        rows[0].panel["goal"] = json!({"history":[{"text":"打印"}]});
        let metrics = score(&rows, &[c]);
        assert_eq!(metrics.retention, Rate { hits: 0, total: 1 });
        assert_eq!(metrics.gaps.len(), 1);
    }

    #[test]
    fn claim_numbers_must_be_complete_in_all_three_buckets() {
        let merged = serde_json::from_value(json!({
            "groups":[{"claim_ids":["C2","C3"],"adopted":["C2"],"reason":"有依据"}],
            "uncertain":["C10、C4 仍需确认"]
        }))
        .unwrap();
        for id in ["C2", "C3", "C4", "C10"] {
            assert!(accounted_for(&merged, id));
        }
        assert!(!accounted_for(&merged, "C1"));
    }

    #[test]
    fn stale_rework_is_not_a_new_alarm() {
        let mut row = observation(2, "");
        row.label.expect = Expect::Quiet;
        row.panel = json!({"top":{"turn":1,"verdict":"looping"},"advice":{"rework":[{"turn":1,"text":"核实"}]}});
        assert!(!row.alarm());
        row.panel["advice"]["rework"][0]["turn"] = json!(2);
        assert!(row.alarm());
    }

    #[test]
    fn no_samples_have_no_rate_or_latency() {
        assert!(score(&[], &[]).detection.percent().is_none());
        assert_eq!(percentile(vec![], 95), None);
        assert_eq!(percentile(vec![7, 1, 3, 2], 50), Some(2));
        assert_eq!(percentile(vec![7, 1, 3, 2], 95), Some(7));
    }
}
