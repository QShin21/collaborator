use super::*;

fn object(child: Value) -> Value {
    json!({"type":"object","properties":{"claims":child},"required":["claims"],"additionalProperties":false})
}

fn sample() -> Value {
    object(json!({"type":"array","items":{
        "type":"object","additionalProperties":false,"required":["severity","count","summary","confidence","verified"],
        "properties":{
            "severity":{"type":"string","enum":["low","medium","high"]},
            "count":{"type":"integer"},
            "summary":{"type":["string","null"],"description":"Optional note","enum":["a","b",null]},
            "confidence":{"type":"number"},
            "verified":{"type":"boolean"}
        }
    }}))
}

#[test]
fn portable_subset_requires_closed_objects_and_eight_levels_at_most() {
    assert_eq!(schema::check_portable(&sample()), Ok(()));
    let mut missing = sample();
    missing["properties"]["claims"]["items"].as_object_mut().unwrap().remove("additionalProperties");
    assert_eq!(schema::check_portable(&missing).unwrap_err(), "$.properties.claims.items: missing \"additionalProperties\": false");
    let mut nested = json!({"type":"string"});
    for _ in 0..7 {
        nested = object(nested);
    }
    assert_eq!(schema::check_portable(&nested), Ok(()));
    for (invalid, path) in [
        (object(nested), "$.properties.claims"),
        (json!({"type":"string"}), "$"),
        (json!({"type":"object","properties":{},"additionalProperties":false,"required":[]}), "$"),
        (json!({"type":"object","properties":{"x":{"type":"string"}},"additionalProperties":false,"required":[]}), "$.required"),
        (object(json!({"type":"integer","minimum":0})), "$.properties.claims.minimum"),
        (object(json!({"type":"string","$ref":"#/other"})), "$.properties.claims.$ref"),
        (object(json!({"type":["string","integer","null"]})), "$.properties.claims"),
        (object(json!({"type":"array"})), "$.properties.claims"),
        (object(json!({"type":"string","enum":["ok",null]})), "$.properties.claims.enum"),
        (object(json!({"type":"boolean","enum":[false]})), "$.properties.claims.enum"),
    ] {
        assert!(schema::check_portable(&invalid).unwrap_err().starts_with(path));
    }
}

#[test]
fn validation_reports_schema_paths_without_copying_output() {
    let s = sample();
    let item = json!({"severity":"low","count":1.0,"summary":null,"confidence":0.5,"verified":true});
    let valid = json!({"claims":[item,item,item]});
    assert_eq!(schema::validate(&s, &valid), Ok(()));
    let mut missing = valid.clone();
    missing["claims"][2].as_object_mut().unwrap().remove("count");
    assert!(schema::validate(&s, &missing).unwrap_err().starts_with("$.claims[2].count"));
    for (key, value, path) in [
        ("extra", json!(true), "$.claims[2]"),
        ("count", json!(1.5), "$.claims[2].count"),
        ("count", json!("1"), "$.claims[2].count"),
        ("severity", json!("urgent"), "$.claims[2].severity"),
        ("verified", Value::Null, "$.claims[2].verified"),
        ("confidence", json!(false), "$.claims[2].confidence"),
    ] {
        let mut invalid = valid.clone();
        invalid["claims"][2][key] = value;
        let message = schema::validate(&s, &invalid).unwrap_err();
        assert!(message.starts_with(path));
        assert!(!message.contains("urgent"));
    }
}
