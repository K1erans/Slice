//! What a turn used, as each tool reports it.
use super::*;

fn used(input: u64, cached: u64, output: u64) -> Option<Usage> {
    Some(Usage {
        input,
        cached,
        output,
    })
}

/// The turn that answers with `usage` on its `result` event.
fn claude_turn(usage: Value) -> String {
    let result = json!({"type": "result", "subtype": "success", "is_error": false, "result": "x", "usage": usage});
    format!("printf '%s\\n' '{result}'")
}

fn codex_total(total: Value) -> String {
    let line = json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "th", "turnId": "t",
        "tokenUsage": {"total": total}}});
    format!("printf '%s\\n' '{line}'\n")
}

fn codex_counts(input: u64, cached: u64, output: u64) -> String {
    codex_total(
        json!({"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output,
        "reasoningOutputTokens": 1, "totalTokens": input + output}),
    )
}

fn run(harness: Harness, turn: &str) -> Option<Usage> {
    let scripts = Scripts::new();
    match harness {
        Harness::Claude => claude(&scripts, turn, "", ""),
        Harness::Codex => codex(&scripts, turn),
    }
    scripts
        .tools()
        .run_job(
            request(harness, &scripts.dir),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap()
        .usage
}

#[test]
fn claude_counts_what_it_wrote_to_its_cache_as_new() {
    let usage = json!({"input_tokens": 10, "cache_creation_input_tokens": 200,
        "cache_read_input_tokens": 3000, "output_tokens": 40, "service_tier": "standard"});
    assert_eq!(
        run(Harness::Claude, &claude_turn(usage)),
        used(210, 3000, 40)
    );
}

#[test]
fn claude_usage_that_is_missing_or_odd_is_unknown() {
    for usage in [
        Value::Null,
        json!({}),
        json!("many"),
        json!({"input_tokens": 1, "output_tokens": 2}),
        json!({"input_tokens": -1, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 2}),
        json!({"input_tokens": 1.5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 2}),
        json!({"input_tokens": u64::MAX, "cache_creation_input_tokens": 1, "cache_read_input_tokens": 0, "output_tokens": 2}),
    ] {
        assert_eq!(
            run(Harness::Claude, &claude_turn(usage.clone())),
            None,
            "{usage}"
        );
    }
}

#[test]
fn codex_counts_the_last_total_without_its_cached_part() {
    let elsewhere = codex_counts(9, 9, 9).replace(r#""th""#, r#""other""#);
    let turn = codex_counts(100, 20, 5) + &codex_counts(500, 300, 40) + &elsewhere;
    assert_eq!(
        run(Harness::Codex, &(turn + &codex_answer("x"))),
        used(200, 300, 40)
    );
}

#[test]
fn codex_usage_that_is_missing_or_odd_is_unknown() {
    let good = codex_counts(100, 20, 5);
    for turn in [
        String::new(),
        good.clone() + &codex_total(Value::Null),
        good + &codex_total(json!({"inputTokens": 5, "outputTokens": 2})),
        // More cached than read.
        codex_counts(10, 11, 1),
    ] {
        assert_eq!(
            run(Harness::Codex, &(turn.clone() + &codex_answer("x"))),
            None,
            "{turn}"
        );
    }
}

#[test]
fn each_codex_turn_reports_its_own_share() {
    let scripts = Scripts::new();
    // The totals of a thread grow. Turn 3 reports none, so turn 4's share can't be told either.
    let turns = [
        codex_counts(100, 20, 5),
        codex_counts(150, 60, 12),
        ":".into(),
        codex_counts(400, 100, 30),
        codex_counts(410, 105, 31),
    ];
    let cases: String = turns
        .iter()
        .enumerate()
        .map(|(n, turn)| format!("{}) {turn}\n;;\n", n + 1))
        .collect();
    codex(
        &scripts,
        &format!(
            "case $(grep -c '\"method\":\"turn/start\"' \"$HOME/stdin\") in\n{cases}esac\n{}",
            codex_answer("x")
        ),
    );
    let job = scripts
        .tools()
        .start_job(request(Harness::Codex, &scripts.dir))
        .unwrap();
    let mut shares = vec![results(&until_answer(&job))[0].usage];
    for _ in 1..turns.len() {
        job.send("Next?").unwrap();
        shares.push(results(&until_answer(&job))[0].usage);
    }
    assert_eq!(
        shares,
        [used(80, 20, 5), used(10, 40, 7), None, None, used(5, 5, 1)]
    );
    job.close();
    events(&job);
}
