mod common;

use common::{repo, vault};

#[test]
fn unknown_commands_get_suggestions_and_a_pointer_to_help() {
    let r = repo("help-typo");
    let out = vault(&r, &["comit", "-m", "x"]);
    assert_eq!(out.code, 2);
    assert!(
        out.stderr.contains("unknown command \"comit\""),
        "{}",
        out.stderr
    );
    assert!(
        out.stderr.contains("Did you mean `vault commit`?"),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("vault help"), "{}", out.stderr);
    assert!(
        !out.stderr.contains("Everyday commands"),
        "the whole usage text should not be dumped"
    );
    let none = vault(&r, &["qqqqqqqq"]);
    assert!(!none.stderr.contains("Did you mean"), "{}", none.stderr);
}

#[test]
fn usage_errors_show_only_the_commands_own_usage() {
    let r = repo("help-usage");
    let out = vault(&r, &["merge"]);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("merge needs exactly one revision"));
    assert!(
        out.stderr.contains("usage:") && out.stderr.contains("--no-ff"),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("cherry-pick"), "{}", out.stderr);
}

#[test]
fn help_for_one_command_works_both_ways() {
    let r = repo("help-cmd");
    let a = vault(&r, &["help", "push"]).ok();
    let b = vault(&r, &["push", "--help"]).ok();
    assert_eq!(a, b);
    assert!(a.contains("usage:") && a.contains("refspec"), "{a}");
    assert!(vault(&r, &["commit", "--help"]).ok().contains("--amend"));
    assert_eq!(vault(&r, &["help", "nonsense"]).code, 2);
    // The full text is still there for plain `help`.
    assert!(vault(&r, &["help"]).ok().contains("Everyday commands"));
    // `--help` after `--` is a file name, not a request for help.
    assert_ne!(vault(&r, &["add", "--", "--help"]).code, 0);
}

#[test]
fn every_command_is_documented_and_completable() {
    let commands = vault::help::commands();
    let docs =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/COMMANDS.md")).unwrap();
    let completion = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/completions/vault.bash"
    ))
    .unwrap();
    let completion = completion.replace(['"', '=', '\\'], " ");
    let words: Vec<&str> = completion.split_whitespace().collect();
    let mut missing_docs = Vec::new();
    let mut missing_completion = Vec::new();
    for c in &commands {
        if matches!(c.as_str(), "help" | "version") {
            continue;
        }
        if !docs.contains(&format!("vault {c}")) {
            missing_docs.push(c.clone());
        }
        if !words.contains(&c.as_str()) {
            missing_completion.push(c.clone());
        }
    }
    assert!(
        missing_docs.is_empty(),
        "not in docs/COMMANDS.md: {missing_docs:?}"
    );
    assert!(
        missing_completion.is_empty(),
        "not in completions/vault.bash: {missing_completion:?}"
    );
}

#[test]
fn every_command_in_the_usage_text_is_dispatched() {
    let r = repo("help-dispatch");
    for c in vault::help::commands() {
        // `--help` is answered before dispatch, so ask for something the
        // command itself must reject or handle; an unknown command is exit 2
        // with "unknown command".
        let out = vault(&r, &[&c, "--definitely-not-an-option"]);
        assert!(
            !out.stderr.contains(&format!("unknown command {c:?}")),
            "{c} is in the usage text but not dispatched: {}",
            out.stderr
        );
    }
}
