//! The former shared/model-setup.test.ts prompt and reply cases, including byte-for-byte
//! comparison with the stock RPC fixture captured before the port.
use super::{plan::finish, request::Request};
use serde_json::{Value, json};

fn example() -> Value {
    json!({
        "researchModel":"anthropic/claude-opus-4-1",
        "defaultModel":"anthropic/claude-sonnet-4-5",
        "models":[
            {"selector":"anthropic/claude-sonnet-4-5","provider":"anthropic","name":"Claude Sonnet 4.5","contextWindow":1_000_000,"cost":{"input":3,"output":15},"intelligence":61.4},
            {"selector":"openai/gpt-5.2","provider":"openai","name":"GPT-5.2","contextWindow":400_000}
        ],
        "roles":[
            {"id":"default","name":"Default"},
            {"id":"smol","name":"Fast"},
            {"id":"advisor","name":"Advisor"},
            {"id":"reviewer","name":"Reviewer"}
        ],
        "language":"Korean"
    })
}

#[test]
fn requests_are_bounded_and_cannot_use_flags_as_model_selectors() {
    let mut input = example();
    let mut models = Vec::new();
    for i in 0..500 {
        models.push(json!({"selector":format!("p/m{i}"),"provider":"p"}));
    }
    input["models"] = json!(models);
    assert!(Request::read(input.clone()).is_ok());
    models.push(models[0].clone());
    input["models"] = json!(models);
    assert!(Request::read(input).is_err());
    for (field, value) in [
        ("researchModel", json!("--help")),
        ("defaultModel", json!("-p/m")),
        ("defaultModel", Value::Null),
        ("models", json!([])),
        ("models", json!([["p/m", "p"]])),
        (
            "models",
            json!([{"selector":"p/m","provider":"p","cost":[1,2]}]),
        ),
        (
            "models",
            json!([{"selector":"p/model","provider":"p","cost":{"input":-1}}]),
        ),
        ("roles", json!([{"id":"a b","name":"bad"}])),
        ("roles", json!([["default", "Default"]])),
        ("roles", json!([{"id":"a","name":"bad","section":null}])),
        ("language", json!("\nEnglish")),
        ("language", json!("Ⅳ")),
    ] {
        let mut invalid = example();
        invalid[field] = value;
        assert!(Request::read(invalid).is_err(), "{field}");
    }
}

#[test]
fn reproduces_the_captured_prompt_and_groups_builtins_before_custom_roles() {
    let captured: Value = serde_json::from_str(&crate::json::whole_surrogates(include_str!(
        "../../models/captured.json"
    )))
    .unwrap();
    let input = json!({
        "researchModel":"anthropic/claude-opus-4-1",
        "models":[
            {"selector":"anthropic/claude-opus-4-1","provider":"anthropic"},
            {"selector":"openai/gpt-5.2","provider":"openai"}
        ],
        "roles":[{"id":"default","name":"Default"},{"id":"advisor","name":"Advisor"}]
    });
    assert_eq!(
        Request::read(input).unwrap().prompt(),
        captured["input"][0]["prompt"]
    );
    let prompt = Request::read(example()).unwrap().prompt();
    assert!(!prompt.contains("claude-opus-4-1"));
    assert_eq!(
        prompt
            .lines()
            .filter(|l| l.starts_with("### "))
            .collect::<Vec<_>>(),
        ["### Conversation", "### Agent work", "### Other roles"]
    );
    for part in [
        r#"- anthropic/claude-sonnet-4-5 (provider anthropic; name "Claude Sonnet 4.5"; context window 1M tokens; $3 input / $15 output per 1M tokens; catalog intelligence score 61)"#,
        r#"- openai/gpt-5.2 (provider openai; name "GPT-5.2"; context window 400K tokens)"#,
        r#""model" is one of: anthropic/claude-sonnet-4-5, openai/gpt-5.2."#,
        "current default model is anthropic/claude-sonnet-4-5",
        "- reviewer (Reviewer): Reviewer (chat role)",
        r#""role" is one of: default, smol, advisor, reviewer."#,
        r#"Write every "reason" and "notes" in Korean."#,
    ] {
        assert!(prompt.contains(part), "{part}");
    }
    let mut custom = example();
    custom["roles"] = json!([{"id":"review","name":"Review","section":"kind"}]);
    let prompt = Request::read(custom).unwrap().prompt();
    assert!(!prompt.contains("### Conversation"));
    assert!(prompt.contains("### Other roles\n- review (Review): Review (kind role)"));
    let mut rounding = example();
    rounding["models"][0]["contextWindow"] = json!(1_125_000);
    rounding["models"][1]["contextWindow"] = json!(1_045_000);
    rounding["models"][0]["intelligence"] = json!(-2.5);
    let prompt = Request::read(rounding).unwrap().prompt();
    assert!(prompt.contains("1.13M tokens"));
    assert!(prompt.contains("1.04M tokens"));
    assert!(prompt.contains("intelligence score -2"));
}

#[test]
fn last_valid_plan_wins_even_among_echoes_and_code_fences() {
    let request = Request::read(example()).unwrap();
    let valid = json!({
        "assignments":[
            {"role":"default","model":"anthropic/claude-sonnet-4-5","reason":"Best coding scores."},
            {"role":"advisor","model":"openai/gpt-5.2","reason":"Different vendor."}
        ],
        "advisor":{"enable":true,"reason":"A strong second vendor."},
        "sources":[{"title":"Leaderboard","url":"https://example.com/board"}],
        "notes":"A brace in a reason: \"} { \""
    });
    let echo = r#"{"assignments":[{"role":"<role id>","model":"<provider/id>"}]}"#;
    for text in [
        valid.to_string(),
        format!("I will answer in this shape: {echo}\n```json\n{valid}\n```\n{{if}} {echo}"),
    ] {
        assert_eq!(
            finish(&request, &text),
            json!({"success":true,"plan":valid,"dropped":[]})
        );
    }
    let partial = finish(
        &request,
        &json!({"assignments":valid["assignments"]}).to_string(),
    );
    assert_eq!(
        partial["plan"]["advisor"],
        json!({"enable":true,"reason":""})
    );
    assert_eq!(
        partial["dropped"],
        json!(["advisor decision missing or malformed"])
    );
}

#[test]
fn repairs_near_misses_but_only_keeps_selected_models_and_web_sources() {
    let request = Request::read(example()).unwrap();
    let raw = json!({
        "assignments":[
            {"role":"Default","model":"anthropic/claude-sonnet-4-5:high","reason":"r1"},
            {"role":"smol","model":"gpt-5.2","reason":" r2 "},
            {"role":"advisor","model":"google/gemini-3-pro"},
            {"role":"image","model":"openai/gpt-5.2"},
            {"role":"default","model":"openai/gpt-5.2"},
            {"role":"slow"}
        ],
        "advisor":{"enable":false},
        "sources":[{"title":" ok ","url":"https://a.example"},{"title":"bad","url":"javascript:alert(1)"},"x"]
    });
    let report = finish(&request, &raw.to_string());
    assert_eq!(
        report["plan"]["assignments"],
        json!([
            {"role":"default","model":"anthropic/claude-sonnet-4-5","reason":"r1"},
            {"role":"smol","model":"openai/gpt-5.2","reason":"r2"}
        ])
    );
    assert_eq!(
        report["plan"]["sources"],
        json!([{"title":"ok","url":"https://a.example"}])
    );
    assert_eq!(
        report["dropped"],
        json!([
            "advisor: \"google/gemini-3-pro\" is not one of the selected models",
            "unknown role \"image\"",
            "default: duplicate assignment",
            "malformed assignment {\"role\":\"slow\"}"
        ])
    );
}

#[test]
fn no_usable_proposal_carries_a_bounded_excerpt_and_the_last_rejection() {
    let mut input = example();
    input["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({"selector":"other/gpt-5.2","provider":"other"}));
    let request = Request::read(input).unwrap();
    for text in [
        "",
        "No JSON here.",
        "{not json}",
        r#"{"assignments":[{"role":"default","model":"gpt-5.2"}]}"#,
    ] {
        let failure = finish(&request, text);
        assert_eq!(failure["code"], "model_setup_no_plan");
        assert_eq!(failure["reply"], text);
    }
    let text = format!(
        "{}{}",
        "😀".repeat(2000),
        r#"{"assignments":[{"role":"image","model":"openai/gpt-5.2"}]}"#
    );
    let failure = finish(&request, &text);
    assert_eq!(failure["reply"], "😀".repeat(2000));
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("unknown role \"image\"")
    );
}
