use super::*;
use collab_core::settings::Intensity;
use collab_supervision::model::Tier::{Fast, Strong};

#[tokio::test]
async fn periodic_reviews_count_from_the_last_checkpoint_even_in_economy() {
    for (intensity, interval) in [(Intensity::Economy, 3), (Intensity::Standard, 3), (Intensity::Standard, 0)] {
        let bench = Bench::new(Settings { intensity, periodic_review_turns: interval, auto_relay: false, ..settings(2) }, steady());
        let mut talk = Talk::new(&bench, "periodic");
        let mut expected = Vec::new();
        for turn in 1..=11 {
            let kind = if turn == 5 { "claims_done" } else { "continue" };
            bench.models.replace(1, Kind::Quick, Ok(quick(kind, "on_track", "按计划")));
            talk.turn("继续", vec![said(&format!("步骤 {turn}"))]).await;
            if turn == 5 {
                expected.insert(0, (5, "completion", "GPT 说做完了"));
            } else if interval != 0 && [3, 8, 11].contains(&turn) {
                expected.insert(0, (turn, "periodic", "例行检查"));
                assert!(bench.shown(Kind::Review).last().unwrap().contains(&format!("步骤 {turn}")));
            }
            let snap = bench.snapshot("periodic");
            let actual: Vec<_> = snap["reviews"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r["turn"].as_u64().unwrap(), r["trigger"].as_str().unwrap(), r["trigger_label"].as_str().unwrap()))
                .collect();
            assert_eq!(actual, expected, "turn {turn}");
            assert_eq!(bench.calls(Kind::Review), [(1, Strong), (2, Strong)].repeat(expected.len()));
        }
        let seats = if intensity == Intensity::Economy { vec![(1, Fast)] } else { vec![(1, Fast), (2, Fast)] };
        assert_eq!(bench.calls(Kind::Quick), seats.repeat(11));
    }
}
