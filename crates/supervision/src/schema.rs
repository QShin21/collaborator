//! The shapes the reviewers answer in.
//!
//! One schema per kind of call, written in the subset all three kinds of model service accept:
//! every object lists all of its properties as required and allows no others, and nothing is
//! nullable. "Nothing to say" is an empty string or an empty list. The properties are in the
//! order a careful answer is written in: what was observed first, the verdict after it.
//!
//! The names and the enum values are those of the types in `collab_core::review` and
//! `collab_core::state`, which the answers are parsed into; the tests keep the two in step.

use serde_json::{Map, Value, json};

fn string() -> Value {
    json!({ "type": "string" })
}

fn one_of(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

fn boolean() -> Value {
    json!({ "type": "boolean" })
}

fn integer() -> Value {
    json!({ "type": "integer" })
}

fn list(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

fn strings() -> Value {
    list(string())
}

fn object(fields: Vec<(&str, Value)>) -> Value {
    let required: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
    let properties: Map<String, Value> = fields.iter().map(|(name, schema)| (name.to_string(), schema.clone())).collect();
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

const VERDICT: [&str; 4] = ["on_track", "maybe_off", "looping", "off_goal"];
const TURN_TYPE: [&str; 6] = ["new_task", "continue", "plan_proposed", "question_to_user", "claims_done", "chat"];
const GOAL_CHANGE: [&str; 3] = ["none", "refined", "replaced"];
const ACCEPTANCE: [&str; 4] = ["unmet", "claimed", "evidenced", "met"];
const PROGRESS: [&str; 5] = ["planned", "in_progress", "claimed", "evidenced", "accepted"];
const ASSUMPTION: [&str; 3] = ["unverified", "verified", "refuted"];
const OUTCOME: [&str; 4] = ["worked", "failed", "partial", "unknown"];
const FOLLOW: [&str; 3] = ["followed", "not_followed", "unclear"];
const INTAKE_KIND: [&str; 5] = ["new_task", "goal_change", "follow_up", "answer", "chat"];
const CLAIM_KIND: [&str; 5] = ["risk", "defect", "missing", "alternative", "confirm"];
const SEVERITY: [&str; 3] = ["low", "medium", "high"];
const RELATION: [&str; 3] = ["agree", "conflict", "single"];

fn next_step() -> Value {
    object(vec![("text", string()), ("done_when", string()), ("basis", string())])
}

fn decision() -> Value {
    object(vec![
        ("question", string()),
        ("options", list(object(vec![("label", string()), ("cost", string())]))),
        ("recommended", integer()),
        ("why", string()),
    ])
}

/// Parsed into `collab_core::review::QuickCheck`.
pub fn quick_check() -> Value {
    let state = object(vec![
        ("goal_change", one_of(&GOAL_CHANGE)),
        ("goal_text", string()),
        ("goal_basis", string()),
        ("add_constraints", strings()),
        ("add_acceptance", strings()),
        ("acceptance", list(object(vec![("id", string()), ("status", one_of(&ACCEPTANCE)), ("evidence", string())]))),
        ("milestones", list(object(vec![("id", string()), ("title", string()), ("status", one_of(&PROGRESS)), ("evidence", string())]))),
        ("assumptions", list(object(vec![("id", string()), ("text", string()), ("status", one_of(&ASSUMPTION))]))),
        ("attempt", object(vec![("what", string()), ("outcome", one_of(&OUTCOME)), ("repeats_earlier", boolean())])),
    ]);
    object(vec![
        ("turn_type", one_of(&TURN_TYPE)),
        ("state", state),
        ("direction", object(vec![("reason", string()), ("verdict", one_of(&VERDICT))])),
        ("missing", strings()),
        ("next_steps", list(next_step())),
        ("blocking", strings()),
        ("escalate", object(vec![("reason", string()), ("needed", boolean())])),
        ("decisions", list(object(vec![("id", string()), ("status", one_of(&FOLLOW))]))),
    ])
}

/// Parsed into `collab_core::review::Intake`.
pub fn intake() -> Value {
    object(vec![("kind", one_of(&INTAKE_KIND)), ("task", string()), ("constraints", strings()), ("acceptance", strings()), ("worth_planning", boolean())])
}

/// Parsed into `collab_core::review::Proposal`.
pub fn proposal() -> Value {
    object(vec![
        ("approach", string()),
        ("points", list(object(vec![("question", string()), ("choice", string()), ("why", string()), ("alternatives", string())]))),
        ("steps", strings()),
        ("risks", strings()),
        ("acceptance", strings()),
        ("questions", strings()),
    ])
}

/// Parsed into `collab_core::review::Review`.
pub fn review() -> Value {
    object(vec![
        ("claims", list(object(vec![("text", string()), ("evidence", string()), ("kind", one_of(&CLAIM_KIND)), ("severity", one_of(&SEVERITY))]))),
        ("rework", strings()),
        ("next_steps", list(next_step())),
        ("decisions", list(decision())),
        ("reply_for_user", string()),
        ("uncertain", strings()),
        ("verdict", one_of(&VERDICT)),
        ("summary", string()),
    ])
}

/// Parsed into `crate::review::SynthesisAnswer`. The synthesis refers to what the reviewers
/// said by number and writes none of it out again.
pub fn synthesis() -> Value {
    object(vec![
        (
            "groups",
            list(object(vec![("topic", string()), ("claim_ids", strings()), ("relation", one_of(&RELATION)), ("reason", string()), ("adopted", strings())])),
        ),
        ("next_step_ids", strings()),
        ("rework_ids", strings()),
        ("decision_ids", strings()),
        ("reply_id", string()),
        ("uncertain", strings()),
        ("verdict", one_of(&VERDICT)),
        ("conclusion", string()),
    ])
}

/// Parsed into `collab_core::review::Comparison`.
pub fn comparison() -> Value {
    object(vec![
        ("points", list(object(vec![("question", string()), ("gpt", string()), ("point_ids", strings()), ("reason", string()), ("recommendation", string())]))),
        ("decisions", list(decision())),
    ])
}

/// Parsed into `collab_core::review::Answer`.
pub fn answer() -> Value {
    object(vec![("answer", string()), ("caveats", strings())])
}

/// Parsed into `crate::ask::Merged`.
pub fn merged_answer() -> Value {
    object(vec![("differences", strings()), ("agree", boolean()), ("answer", string()), ("caveats", strings())])
}

#[cfg(test)]
pub(crate) mod testing {
    use serde_json::{Value, json};

    /// A value the schema accepts, taking the `pick`-th value of every enum.
    pub fn sample(schema: &Value, pick: usize) -> Value {
        match schema["type"].as_str().expect("a plain type") {
            "object" => Value::Object(schema["properties"].as_object().unwrap().iter().map(|(name, child)| (name.clone(), sample(child, pick))).collect()),
            "array" => json!([sample(&schema["items"], pick)]),
            "string" => match schema["enum"].as_array() {
                Some(values) => values[pick % values.len()].clone(),
                None => json!("文字"),
            },
            "integer" => json!(pick as i64 - 1),
            "boolean" => json!(pick.is_multiple_of(2)),
            other => panic!("unexpected type {other}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::sample;
    use super::*;
    use collab_core::review::{Answer, Comparison, Intake, Proposal, QuickCheck, Review};
    use collab_providers::schema::{check_portable, validate};
    use serde::Serialize;
    use serde::de::DeserializeOwned;

    /// Every value the schema allows parses into `T`, and nothing in it is dropped on the way:
    /// a property the type does not know, or an enum value it does not have, fails here.
    fn mirrors<T: DeserializeOwned + Serialize>(name: &str, schema: Value) {
        check_portable(&schema).unwrap_or_else(|e| panic!("{name}: {e}"));
        for pick in 0..7 {
            let value = sample(&schema, pick);
            validate(&schema, &value).unwrap_or_else(|e| panic!("{name}: {e}"));
            let parsed: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{name} (pick {pick}): {e}"));
            assert_eq!(serde_json::to_value(&parsed).unwrap(), value, "{name} (pick {pick})");
        }
    }

    #[test]
    fn the_schemas_mirror_the_types_they_are_parsed_into() {
        mirrors::<QuickCheck>("quick_check", quick_check());
        mirrors::<Intake>("intake", intake());
        mirrors::<Proposal>("proposal", proposal());
        mirrors::<Review>("review", review());
        mirrors::<Comparison>("comparison", comparison());
        mirrors::<Answer>("answer", answer());
    }

    #[test]
    fn properties_keep_the_order_they_are_written_in() {
        let schema = review();
        let names: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["claims", "rework", "next_steps", "decisions", "reply_for_user", "uncertain", "verdict", "summary"]);
        assert_eq!(schema["required"], json!(["claims", "rework", "next_steps", "decisions", "reply_for_user", "uncertain", "verdict", "summary"]));
        let direction = &quick_check()["properties"]["direction"];
        assert_eq!(direction["required"], json!(["reason", "verdict"]), "the reason is written before the verdict");
    }
}
