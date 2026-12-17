use super::*;

#[tokio::test]
async fn interrupt_reconciles_unreported_work_and_flags_the_interruption_for_each_reviewer() {
    let bench = Bench::new(Settings { auto_gate: true, ..settings(2) }, steady());
    let mut talk = Talk::new(&bench, "interrupted");
    talk.says("排查导入失败").await;
    talk.turns[0].items.extend([ran("cargo test import", 101, "missing cursor row"), said("正在定位游标")]);
    talk.publish();
    let answer = bench.hook("interrupted", HookEvent::Interrupt { turn_id: talk.turn_id() }).await;
    assert_eq!(answer, json!({"output":{}}));
    assert_eq!(bench.calls(Kind::Quick), [(1, Tier::Fast), (2, Tier::Fast)]);
    for text in bench.shown(Kind::Quick) {
        for expected in ["### 第 1 轮（被用户中断）", "这一轮被用户中断了", "排查导入失败", "cargo test import", "missing cursor row", "正在定位游标"]
        {
            assert!(text.contains(expected), "{expected}");
        }
    }
    let row = bench.app.store.turn("interrupted", &talk.turn_id()).unwrap().unwrap();
    assert_eq!(row.status, TurnStatus::Interrupted);
    assert_eq!(row.check_status, s::CHECK_DONE);
    let snap = bench.snapshot("interrupted");
    assert_eq!(snap["activity"]["running"], false);
    assert_eq!(snap["top"]["turn"], 1);
    assert_eq!(snap["top"]["status"]["code"], "checked");
}
