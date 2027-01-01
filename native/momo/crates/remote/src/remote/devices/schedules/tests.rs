use super::*;
use crate::remote::devices::{notices, routes};
use serde_json::json;

fn draft() -> Value {
    json!({"name":"task","prompt":"check","cwd":"/work","model":null,"autoApprove":false,"enabled":true,
        "frequency":{"kind":"daily","time":"09:00","days":[1]},"precheck":"test -f ready"})
}

#[test]
fn host_projects_create_and_save_before_main_and_preserves_the_envelope() {
    let router = routes::host_router(0, 0);
    for (method, params) in [
        ("host.schedules.create", json!({"draft":draft()})),
        (
            "host.schedules.command",
            json!({"requestId":"key","request":{"action":"save","id":"s","draft":draft()}}),
        ),
    ] {
        let expected = json!({"t":"req","id":12,"method":method,"epoch":"e","params":params});
        let mut frame = expected.clone();
        let path = if method.ends_with("create") {
            "/params/draft"
        } else {
            "/params/request/draft"
        };
        let raw = frame.pointer_mut(path).unwrap();
        raw["resultsTo"] = json!({"kind":"session","session":"local"});
        if method.ends_with("create") {
            raw["wakeSession"] = json!("local");
        }
        raw["frequency"]["extra"] = true.into();
        frame["params"]["extra"] = true.into();
        let mut bytes = serde_json::to_vec(&frame).unwrap();
        assert!(!router("req", &mut bytes));
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
    }
    // Unknown details have no nesting or Unicode requirements. A JS string in a known field
    // keeps its original units across the host link, even when no Rust String could hold it.
    let deep = format!("{}0{}", "[".repeat(200), "]".repeat(200));
    let mut odd = format!(r#"{{"t":"req","id":2,"method":"host.schedules.log","params":{{"runId":"\ud800","unused":{deep}}}}}"#).into_bytes();
    assert!(!router("req", &mut odd));
    assert_eq!(
        odd,
        br#"{"t":"req","id":2,"method":"host.schedules.log","params":{"runId":"\ud800"}}"#
    );
    let mut invalid = br#"{"t":"req","id":9,"method":"other","m\u0065thod":"host.schedules.log","params":{"runId":3}}"#.to_vec();
    assert!(!router("req", &mut invalid));
    assert_eq!(
        serde_json::from_slice::<Value>(&invalid).unwrap()["params"],
        Value::Null
    );
}

/// A precheck or thinking level taken away reaches the host as null; one the save does not name stays unnamed.
#[test]
fn a_removed_field_of_a_draft_crosses_as_null() {
    let save = |draft: &Value| {
        let request = json!({"request":{"action":"save","id":"s","draft":draft}});
        Method::Command.params(&request).unwrap()["request"]["draft"].clone()
    };
    let mut removed = draft();
    removed["precheck"] = Value::Null;
    removed["thinking"] = Value::Null;
    assert_eq!(save(&removed), removed);
    removed.as_object_mut().unwrap().remove("precheck");
    assert!(save(&removed).get("precheck").is_none());
}

#[test]
fn bounds_remote_drafts_in_unicode_code_points_without_applying_local_save_rules() {
    let create = |draft: &Value| Method::Create.params(&json!({"draft":draft}));
    for (field, max) in [
        ("name", 200),
        ("prompt", 200_000),
        ("cwd", 4096),
        ("model", 200),
    ] {
        let mut d = draft();
        let exact = "😀".repeat(max);
        d[field] = json!(exact);
        assert!(create(&d).is_some());
        d[field] = json!(format!("{exact}x"));
        assert!(create(&d).is_none());
    }
    for (field, val) in [
        (
            "frequency",
            json!({"kind":"daily","time":"12:000","days":[]}),
        ),
        (
            "frequency",
            json!({"kind":"daily","time":"","days":[1,2,3,4,5,6,7,8]}),
        ),
        ("frequency", json!({"kind":"interval","minutes":1.5})),
        (
            "frequency",
            json!({"kind":"interval","minutes":9_007_199_254_740_992_u64}),
        ),
        ("frequency", json!({"kind":"cron","spec":"*"})),
        ("thinking", json!("unknown")),
        ("worktree", Value::Null),
        ("autoApprove", json!("yes")),
    ] {
        let mut d = draft();
        d[field] = val;
        assert!(create(&d).is_none());
    }
    for frequency in [
        json!({"kind":"interval","minutes":-1.0}),
        json!({"kind":"once","at":""}),
        json!({"kind":"cron","expr":""}),
    ] {
        let mut d = draft();
        d["frequency"] = frequency;
        assert!(create(&d).is_some());
    }
}

#[test]
fn projects_each_event_source_and_rejects_invalid_optional_fields() {
    for (event, key, bad) in [
        (
            json!({"source":"webhook","key":"k","signedBy":"github","where":[{"path":"p","op":"=","values":["v"]}]}),
            "pick",
            json!(vec![""; 13]),
        ),
        (
            json!({"source":"github","repo":"r","events":["ci_failure"],"run":{"id":1},"conclusion":"failure"}),
            "events",
            json!(["other"]),
        ),
        (json!({"source":"files","path":""}), "path", Value::Null),
        (
            json!({"source":"git","repo":"r","branch":"b"}),
            "branch",
            json!("x".repeat(251)),
        ),
        (
            json!({"source":"session","events":["done"]}),
            "events",
            json!(vec!["done"; 4]),
        ),
        (
            json!({"source":"email","account":"a","from":"f"}),
            "subject",
            Value::Null,
        ),
        (
            json!({"source":"calendar","url":"a","leadMinutes":0}),
            "url",
            json!("x".repeat(2001)),
        ),
        (
            json!({"source":"telegram","account":"a","from":["42"]}),
            "from",
            json!([42]),
        ),
        (
            json!({"source":"discord","account":"a","channel":"73","from":["42"]}),
            "channel",
            json!(73),
        ),
        (
            json!({"source":"slack","account":"a","from":[]}),
            "from",
            json!(vec![""; 11]),
        ),
        (
            json!({"source":"linear","account":"a","from":[],"handle":"h"}),
            "handle",
            json!("x".repeat(41)),
        ),
        (
            json!({"source":"google","account":"a","leadMinutes":1}),
            "leadMinutes",
            json!(1.1),
        ),
    ] {
        let mut raw = event.clone();
        raw["unknown"] = true.into();
        assert_eq!(EVENT.read(&raw), Some(event));
        raw[key] = bad;
        assert!(EVENT.read(&raw).is_none());
    }
}

#[test]
fn checks_all_commands_and_the_forwarded_request_id() {
    let command = |r: &Value| Method::Command.params(&json!({"request":r}));
    for request in [
        json!({"action":"get"}),
        json!({"action":"save","draft":draft()}),
        json!({"action":"delete","id":"s"}),
        json!({"action":"setEnabled","id":"s","enabled":true}),
        json!({"action":"setPaused","paused":false}),
        json!({"action":"runNow","id":"s"}),
        json!({"action":"stop","runId":"r"}),
        json!({"action":"rotateKey","id":"s","keepOld":true}),
        json!({"action":"setSecret","id":"s","sender":null}),
        json!({"action":"sampleCall","id":"s"}),
    ] {
        assert_eq!(command(&request), Some(json!({"request":request})));
    }
    for request in [
        json!({}),
        json!({"action":"wipe"}),
        json!({"action":"delete"}),
        json!({"action":"delete","id":""}),
        json!({"action":"stop","runId":"x".repeat(201)}),
        json!({"action":"setSecret","id":"s","sender":"unknown"}),
        json!({"action":"setSecret","id":"s","sender":null,"secret":""}),
    ] {
        assert!(command(&request).is_none());
    }
    for id in ["".into(), "x".repeat(101)] {
        assert!(
            Method::Command
                .params(&json!({"request":{"action":"get"},"requestId":id}))
                .is_none()
        );
    }
}

#[test]
fn state_replies_creations_and_notices_use_the_same_projection() {
    let mut schedule = draft();
    schedule["id"] = "s".into();
    schedule["createdAt"] = "now".into();
    schedule["wakeSession"] = "/bots/ada/home.jsonl".into();
    schedule["fired"] = json!({"run":"r","at":"now","outcome":"event_matched"});
    let run = json!({"id":"r","scheduleId":"s","startedAt":"now","endedAt":null,"trigger":"event",
        "status":"running","exitCode":null,"error":null,"asked":["why"],"usage":{"input":1,"output":0,"cost":0.1,"cacheRead":0,"cacheWrite":0}});
    let state = json!({"paused":false,"schedules":[schedule],"runs":[run],"nextRuns":{"s":null},
        "calls":{"s":[{"id":"c","at":"","verdict":"off","sample":true}]},
        "asking":{"s":[{"person":"U1","name":"Kim","place":"C1","at":"now"}]},"deviceEdits":true,"devicePrechecks":true});
    let duplicate = br#"{"data":{"paused":false,"schedules":[],"runs":[],"nextRuns":{"s":1,"\u0073":null,"__proto__":false}}}"#;
    assert_eq!(
        notices::schedules(duplicate).unwrap()["nextRuns"],
        json!({"s":null})
    );
    let check = |input: &Value, expected: Option<Value>| {
        assert_eq!(Method::Command.reply(input), expected);
        assert_eq!(
            notices::schedules(&serde_json::to_vec(&json!({"data": input})).unwrap()),
            expected
        );
        assert_eq!(
            Method::Create.reply(&json!({"id":"s","state":input})),
            expected.map(|s| json!({"id":"s","state":s}))
        );
    };
    let mut extra = state.clone();
    extra["schedules"][0]["resultsTo"] = json!({"kind":"session","session":"local"});
    extra["threads"] = json!({});
    extra["runs"][0]["usage"]["other"] = false.into();
    check(&extra, Some(state.clone()));
    for (path, val) in [
        ("/paused", json!("no")),
        ("/schedules/0/fired/outcome", json!("other")),
        ("/runs/0/trigger", json!("other")),
        ("/runs/0/asked", json!(vec![""; 51])),
        ("/runs/0/asked", json!(["x".repeat(401)])),
        ("/runs/0/usage/input", Value::Null),
        ("/calls/s/0/sample", json!(false)),
        ("/nextRuns/s", json!(1)),
    ] {
        let mut invalid = state.clone();
        *invalid.pointer_mut(path).unwrap() = val;
        check(&invalid, None);
    }
    assert!(
        Method::Create
            .reply(&json!({"id":1,"state":state}))
            .is_none()
    );
    assert_eq!(Method::Log.reply(&json!("tail")), Some(json!("tail")));
    assert!(Method::Log.reply(&json!(false)).is_none());
}
